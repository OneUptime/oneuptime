//! The setup tools (Node's `SetupTools.ts`): each asks the setup action route,
//! `POST /api/setup-actions/run`, to run Ask AI's own action as the person signed in, and answers
//! with what it made in the card's words. A project API key is refused before any request. What
//! the route makes is tested with the route (`ou-ai/tests/setup_action_run.rs`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_mcp::catalog::McpToolFailure;
use ou_mcp::*;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";
const DELEGATION_TOKEN: &str = "delegation-token-of-a-signed-in-client";

/// What a request to the API was: its path, its body and its headers.
type Sent = (String, Value, Vec<(String, String)>);

/// The app's API, which answers each request with `answer` and keeps what it was sent.
#[derive(Debug)]
struct Api {
    answer: McpApiResponse,
    sent: Mutex<Vec<Sent>>,
}

impl Api {
    fn answering(status: u16, body: Value) -> Arc<Self> {
        Arc::new(Self {
            answer: McpApiResponse { status, body },
            sent: Mutex::new(Vec::new()),
        })
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent
            .lock()
            .map(|sent| sent.clone())
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl McpApiClient for Api {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((path.to_owned(), body, headers.to_vec()));
        }
        Ok(self.answer.clone())
    }
}

/// Runs `tool` with `arguments` as `ctx`, on a backend whose API is `api` (and whose database is
/// never reached: the tools read none).
async fn call(
    api: &Arc<Api>,
    ctx: &ToolExecutionContext,
    tool: &str,
    arguments: Value,
) -> TestResult<Result<Value, McpToolFailure>> {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let backend =
        PgMcpBackend::new(service).with_api_client(Arc::clone(api) as Arc<dyn McpApiClient>);
    let catalog = McpCatalog::build_from_schema_ir();
    let descriptor = catalog
        .find_tool(tool)
        .ok_or_else(|| format!("the catalog has no {tool}"))?;
    let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
    Ok(backend
        .execute_tool_reporting_status(&catalog, descriptor, &arguments, ctx)
        .await)
}

fn signed_in() -> ToolExecutionContext {
    ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        user_id: Some("c3333333-3333-4333-8333-333333333333".to_owned()),
        is_oauth: true,
        delegation_token: Some(DELEGATION_TOKEN.to_owned()),
        ..ToolExecutionContext::default()
    }
}

#[tokio::test]
async fn a_setup_tool_asks_the_route_to_run_its_action_as_the_person() -> TestResult {
    let made = json!({
        "action": "set_up_website_monitoring",
        "title": "Set up monitoring for example.com",
        "details": [
            "A website monitor checks https://example.com every minute.",
            "You own this monitor, so you are emailed when its status changes.",
        ],
        "message": "Created the Website monitor \"example.com\", checking https://example.com every minute.",
        "record": { "type": "MonitorView", "params": { "monitorId": "a1111111-1111-4111-8111-111111111111" } },
    });
    let api = Api::answering(200, made.clone());
    let answer = call(
        &api,
        &signed_in(),
        "set_up_website_monitoring",
        json!({ "address": "example.com", "checkEveryMinutes": 1 }),
    )
    .await?
    .map_err(|failure| failure.message)?;
    assert_eq!(
        api.sent(),
        vec![(
            "/api/setup-actions/run".to_owned(),
            json!({
                "action": "set_up_website_monitoring",
                "arguments": { "address": "example.com", "checkEveryMinutes": 1 },
            }),
            vec![(
                "x-oneuptime-mcp-delegation".to_owned(),
                DELEGATION_TOKEN.to_owned()
            )],
        )]
    );
    assert_eq!(
        answer,
        json!({
            "success": true,
            "operation": "set_up_website_monitoring",
            "made": "Set up monitoring for example.com",
            "details": made["details"],
            "message": made["message"],
            "record": made["record"],
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_project_api_key_is_refused_before_any_request_and_a_refusal_is_the_routes() -> TestResult
{
    let api = Api::answering(200, json!({}));
    let api_key = ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        api_key: Some("setup-tools-api-key".to_owned()),
        ..ToolExecutionContext::default()
    };
    for tool in SETUP_TOOL_NAMES {
        if tool == "who_is_told" {
            continue;
        }
        let refused = call(&api, &api_key, tool, json!({}))
            .await?
            .err()
            .ok_or_else(|| format!("{tool} answered an API key"))?;
        let expected_prefix = match tool {
            "invite_people" => {
                "invite_people sends each invitation in the name of the person signed in to OneUptime"
                    .to_owned()
            }
            "set_how_to_reach_me" => {
                "set_how_to_reach_me sets how pages reach the person signed in to OneUptime"
                    .to_owned()
            }
            _ => format!(
                "{tool} acts as the person signed in to OneUptime, as Ask AI's setup actions do"
            ),
        };
        assert!(
            refused.message.starts_with(&expected_prefix),
            "{tool}: {}",
            refused.message
        );
    }
    assert!(api.sent().is_empty());

    // `who_is_told` is read-only and answers a project API key too.
    let who_api = Api::answering(
        200,
        json!({
            "action": "who_is_told",
            "details": [],
            "message": "Website monitor \"example.com\" opens a Critical incident and emails its owners.",
            "record": { "type": "MonitorView", "params": { "monitorId": "a1111111-1111-4111-8111-111111111111" } },
        }),
    );
    let who_answer = call(
        &who_api,
        &api_key,
        "who_is_told",
        json!({ "monitor": "example.com" }),
    )
    .await?
    .map_err(|failure| failure.message)?;
    assert_eq!(
        who_api.sent(),
        vec![(
            "/api/setup-actions/run".to_owned(),
            json!({
                "action": "who_is_told",
                "arguments": { "monitor": "example.com" },
            }),
            vec![("apikey".to_owned(), "setup-tools-api-key".to_owned())],
        )]
    );
    assert_eq!(
        who_answer,
        json!({
            "success": true,
            "operation": "who_is_told",
            "details": [],
            "message": "Website monitor \"example.com\" opens a Critical incident and emails its owners.",
            "record": { "type": "MonitorView", "params": { "monitorId": "a1111111-1111-4111-8111-111111111111" } },
        })
    );

    // The route's refusal, with its status code and its words.
    let api = Api::answering(
        400,
        json!({ "message": "Nothing was set up: example.com is checked by the monitor \"example.com\" already." }),
    );
    let refused = call(
        &api,
        &signed_in(),
        "set_up_website_monitoring",
        json!({ "address": "example.com" }),
    )
    .await?
    .err()
    .ok_or("a refused setup was answered")?;
    assert_eq!(refused.status_code, Some(400));
    assert_eq!(
        refused.message,
        "API request failed: 400 - Nothing was set up: example.com is checked by the monitor \"example.com\" already."
    );
    Ok(())
}

#[test]
fn all_twelve_setup_tools_are_listed_with_who_is_told_read_only_and_none_not_offered() {
    let catalog = McpCatalog::build_from_schema_ir();
    assert_eq!(SETUP_TOOL_NAMES.len(), 12);
    for tool in SETUP_TOOL_NAMES {
        let descriptor = catalog.find_tool(tool);
        if tool == "who_is_told" {
            assert!(
                descriptor.is_some_and(|d| {
                    d.access == McpToolAccess::Read
                        && d.annotations.read_only_hint
                        && !d.annotations.destructive_hint
                        && !d.annotations.idempotent_hint
                }),
                "{tool}"
            );
        } else {
            assert!(
                descriptor.is_some_and(|d| {
                    d.access == McpToolAccess::Write && !d.annotations.read_only_hint
                }),
                "{tool}"
            );
        }
        assert!(!RETIRED_LEGACY_TOOL_ALIASES.contains(&tool), "{tool}");
    }
}
