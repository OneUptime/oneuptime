//! The version history of a workflow says what each save of it changed, step by step and setting
//! by setting, and never what a setting holds (#17596): as the server composes it, saved and read
//! through the API.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, send, signed_in_owner, Services,
    TestResult,
};

/// A step as the Workflow Builder saves it: its card on the canvas at `x`, the step's id, its
/// component and its settings.
fn card(key: &str, x: i64, step: &str, component: &str, settings: Value) -> Value {
    json!({ "id": key, "type": "node", "position": { "x": x, "y": 100 }, "data": {
        "id": step,
        "nodeType": "Node",
        "componentType": if component == "manual" { "Trigger" } else { "Component" },
        "metadataId": component,
        "arguments": settings,
    }})
}

fn connection(from: &str, output: &str, to: &str) -> Value {
    json!({ "source": from, "sourceHandle": output, "target": to, "targetHandle": "in" })
}

#[test]
fn the_history_of_a_workflow_says_what_each_save_changed() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let project = project.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];

        // Two emails, one for each answer to a question: only their ids tell them apart.
        let urgent = |to: &str, subject: &str, password: &str| {
            let settings = json!({ "to": to, "subject": subject, "smtp-password": password });
            card("yes", 600, "send-email-1", "send-email", settings)
        };
        let later = |x: i64| card("no", x, "send-email-2", "send-email", json!({}));
        let start = card("start", 0, "manual-1", "manual", json!({}));
        let question = card("if", 300, "if-else-1", "if-else", json!({}));
        let asked = connection("if", "yes", "yes");
        let before = json!({
            "nodes": [start, question, urgent("ada@example.com", "Disk full", "old-secret"), later(600)],
            "edges": [connection("start", "success", "if"), asked],
        });
        let after = json!({
            "nodes": [start, question, urgent("oncall@example.com", "Disk is full", "new-secret"), later(900)],
            "edges": [connection("start", "success", "if"), asked, connection("if", "no", "no")],
        });
        // A workflow that 36 steps are added to at once.
        let steps: Vec<Value> = (0..36)
            .map(|step| {
                card(
                    &format!("log-{step}"),
                    step * 300,
                    &format!("log-{step}"),
                    "log",
                    json!({}),
                )
            })
            .collect();
        let many = json!({ "nodes": steps, "edges": [] });

        for (name, graphs, told) in [
            (
                "Page",
                [before, after],
                [
                    (
                        json!([
                            "Added \"If / Else\" (if-else-1)",
                            "Added \"Manual\" (manual-1)",
                            "Added \"Send Email\" (send-email-1)",
                            "Added \"Send Email\" (send-email-2)",
                            "Connected \"Manual\" (manual-1) to \"If / Else\" (if-else-1)",
                            "Connected the \"Yes\" output of \"If / Else\" (if-else-1) to \"Send Email\" (send-email-1)",
                        ]),
                        6,
                    ),
                    (
                        json!([
                            "Changed \"SMTP Password\", \"Subject\" and \"To Email\" in \"Send Email\" (send-email-1)",
                            "Connected the \"No\" output of \"If / Else\" (if-else-1) to \"Send Email\" (send-email-2)",
                            "Moved \"Send Email\" (send-email-2)",
                        ]),
                        3,
                    ),
                ],
            ),
            (
                "Log",
                [json!({ "nodes": [], "edges": [] }), many],
                [(json!([]), 0), (json!("and 12 more changes"), 36)],
            ),
        ] {
            let [first, second] = graphs;
            let made = json!({ "data": { "projectId": project, "name": name, "graph": first } });
            let made = post_json(&server.router, "/api/workflow", &made, &as_owner).await?;
            assert_eq!(made.status, StatusCode::OK, "{}", made.body);
            let made = made.json()?;
            let id = made["_id"].as_str().ok_or("the workflow has no id")?;
            let saved = Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/workflow/{id}"))
                .header("content-type", "application/json")
                .header("cookie", cookie.as_str())
                .header("tenantid", project.as_str())
                .body(Body::from(json!({ "data": { "graph": second } }).to_string()))?;
            let saved = send(&server.router, saved).await?;
            assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);

            let asked = json!({
                "query": { "workflowId": id },
                "select": { "versionNumber": true, "changes": true, "changeCount": true },
                "sort": { "versionNumber": "ASC" },
            });
            let path = "/api/workflow-version/get-list";
            let read = post_json(&server.router, path, &asked, &as_owner).await?;
            assert_eq!(read.status, StatusCode::OK, "{}", read.body);
            assert!(!read.body.contains("secret"), "a setting is named only");
            let versions = read.json()?;
            let versions = versions["data"].as_array().ok_or("no versions")?;
            assert_eq!(versions.len(), told.len());
            for (version, (changes, count)) in versions.iter().zip(told) {
                assert_eq!(version["changeCount"], count, "{name}: {version}");
                match changes.as_str() {
                    // Of a long list, the last line, which counts the rest.
                    Some(last) => {
                        let lines = version["changes"].as_array().ok_or("no lines")?;
                        assert_eq!(lines.len(), 25);
                        assert_eq!(lines.last(), Some(&json!(last)));
                    }
                    None => assert_eq!(version["changes"], changes, "{name}"),
                }
            }
        }
        Ok(())
    })
}
