//! What a save did not do beside its record, the API says on its answer. The tool that saved the
//! record says it too, or an agent would tell a person that all is done.

use axum::routing::{post, put};
use axum::{Json, Router};
use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
use ou_mcp::*;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CHECK: &str = "a1111111-1111-4111-8111-111111111111";
const PROJECT: &str = "b2222222-2222-4222-8222-222222222222";
const KEY: &str = "c3333333-3333-4333-8333-333333333333";
const LEFT_UNDONE: &str =
    "The check \"Too many\" is saved, but nobody is told when it goes wrong, as its monitor could not be made.";

/// The routes of data checks: each saves, and warns when `is_warning`.
fn routes(is_warning: bool) -> Router {
    let saved = move || async move {
        let warning = is_warning.then_some([("x-oneuptime-write-warning", LEFT_UNDONE)]);
        (warning, Json(json!({ "_id": CHECK, "name": "Too many" })))
    };
    Router::new()
        .route("/api/data-check", post(saved))
        .route("/api/data-check/{id}", put(saved))
}

#[tokio::test]
async fn a_save_tells_what_the_api_warns_of() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tools = catalog.list_tools(Some(&["all"]), WritePolicy::default());
    let caller = ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        api_key: Some(KEY.to_owned()),
        ..ToolExecutionContext::default()
    };
    for (name, arguments) in [
        ("create_data_check", json!({ "name": "Too many" })),
        (
            "update_data_check",
            json!({ "id": CHECK, "name": "Too many" }),
        ),
    ] {
        let tool = tools.iter().find(|tool| tool.name == name).ok_or(name)?;
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        for is_warning in [true, false] {
            let service = PgService::new(
                Arc::new(InMemoryPgExecutor::new()),
                PgServiceConfig::default(),
            );
            let backend = PgMcpBackend::new(Arc::new(service))
                .with_api_client(Arc::new(RouterApiClient::over(routes(is_warning))));
            let answer = backend.execute_tool(tool, &arguments, &caller).await?;
            assert_eq!(answer["success"], json!(true), "{name}: {answer}");
            let warning = is_warning.then_some(LEFT_UNDONE);
            assert_eq!(
                answer.get("warning").and_then(Value::as_str),
                warning,
                "{name}: {answer}"
            );
            let message = answer["message"].as_str().unwrap_or_default();
            assert_eq!(
                message.ends_with(LEFT_UNDONE),
                is_warning,
                "{name}: {message}"
            );
        }
    }
    Ok(())
}
