//! `get_data_table_freshness` and `get_data_table_lineage` (Node's `WorkflowTools.ts`): each asks
//! Data Observability's own route about a watched table, as its caller - an API key's key, a
//! signed-in client's delegation - and answers with each table the route answered, its words
//! the message. What the routes answer is tested with the routes (`ou-domain-platform`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_mcp::catalog::McpToolFailure;
use ou_mcp::*;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";
const API_KEY: &str = "data-table-tools-api-key";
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

/// Runs `get_data_table_freshness` with `arguments` as `ctx`.
async fn freshness(
    api: &Arc<Api>,
    ctx: &ToolExecutionContext,
    arguments: Value,
) -> TestResult<Result<Value, McpToolFailure>> {
    run(api, ctx, GET_DATA_TABLE_FRESHNESS_TOOL_NAME, arguments).await
}

/// Runs the tool `name` with `arguments` as `ctx`, on a backend whose API is `api` (and whose
/// database is never reached: the tool reads none).
async fn run(
    api: &Arc<Api>,
    ctx: &ToolExecutionContext,
    name: &str,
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
    let tool = catalog
        .find_tool(name)
        .ok_or_else(|| format!("the catalog has no {name}"))?;
    let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
    Ok(backend
        .execute_tool_reporting_status(&catalog, tool, &arguments, ctx)
        .await)
}

fn api_key() -> ToolExecutionContext {
    ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        api_key: Some(API_KEY.to_owned()),
        ..ToolExecutionContext::default()
    }
}

#[tokio::test]
async fn a_tables_freshness_is_asked_of_its_route_as_the_caller() -> TestResult {
    let route_answer = json!({
        "tables": [
            {
                "dataAssetId": "a1111111-1111-4111-8111-111111111111",
                "table": "public.orders",
                "freshness": "Late",
                "answer": "public.orders on Orders DB is late by 3 hours: it last changed 5 hours ago; it usually changes every hour. No open alert on it.",
            },
            {
                "dataAssetId": "a2222222-2222-4222-8222-222222222222",
                "table": "public.orders",
                "freshness": "Fresh",
                "answer": "public.orders on Sales DB is fresh.",
            },
        ],
    });
    let api = Api::answering(200, route_answer.clone());
    let answer = freshness(&api, &api_key(), json!({ "table": "public.orders" }))
        .await?
        .map_err(|failure| failure.message)?;
    assert_eq!(
        api.sent(),
        vec![(
            "/api/data-observability/tables/freshness".to_owned(),
            json!({ "table": "public.orders" }),
            vec![("apikey".to_owned(), API_KEY.to_owned())],
        )]
    );
    assert_eq!(
        answer,
        json!({
            "success": true,
            "operation": "get_data_table_freshness",
            "table": "public.orders",
            "matches": 2,
            "tables": route_answer["tables"],
            "message": "public.orders on Orders DB is late by 3 hours: it last changed 5 hours ago; it usually changes every hour. No open alert on it.\npublic.orders on Sales DB is fresh.",
        })
    );

    // A client that signed in asks with its delegation.
    let api = Api::answering(200, json!({ "tables": [] }));
    let signed_in = ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        user_id: Some("c3333333-3333-4333-8333-333333333333".to_owned()),
        is_oauth: true,
        delegation_token: Some(DELEGATION_TOKEN.to_owned()),
        ..ToolExecutionContext::default()
    };
    let answer = freshness(&api, &signed_in, json!({ "table": "orders" }))
        .await?
        .map_err(|failure| failure.message)?;
    assert_eq!(
        api.sent()[0].2,
        vec![(
            "x-oneuptime-mcp-delegation".to_owned(),
            DELEGATION_TOKEN.to_owned()
        )]
    );
    assert_eq!(answer["matches"], json!(0));
    assert_eq!(
        answer["message"],
        json!("No table Data Observability watches is called \"orders\".")
    );
    Ok(())
}

#[tokio::test]
async fn nothing_is_asked_without_a_table_or_a_credential_and_a_refusal_is_the_routes() -> TestResult
{
    let api = Api::answering(200, json!({ "tables": [] }));
    let refused = freshness(&api, &api_key(), json!({}))
        .await?
        .err()
        .ok_or("a call without a table was answered")?;
    assert_eq!(refused.message, "'table' is required.");
    let anonymous = ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        ..ToolExecutionContext::default()
    };
    let refused = freshness(&api, &anonymous, json!({ "table": "orders" }))
        .await?
        .err()
        .ok_or("a call without a credential was answered")?;
    assert_eq!(
        refused.message,
        "API key is required. Please provide x-api-key header in your request."
    );
    assert!(api.sent().is_empty());

    // The route's refusal, with its status code and its answer.
    let api = Api::answering(
        403,
        json!({ "error": "You do not have permission to read Data Observability." }),
    );
    let refused = freshness(&api, &api_key(), json!({ "table": "orders" }))
        .await?
        .err()
        .ok_or("a refused read was answered")?;
    assert_eq!(refused.status_code, Some(403));
    assert_eq!(
        refused.message,
        "API request failed: 403 - You do not have permission to read Data Observability."
    );
    Ok(())
}

#[tokio::test]
async fn a_tables_lineage_is_asked_of_its_route_as_the_caller_steps_held_to_five() -> TestResult {
    let route_answer = json!({
        "depth": 5,
        "tables": [
            {
                "dataAssetId": "a1111111-1111-4111-8111-111111111111",
                "name": "public.orders",
                "database": "Orders DB",
                "upstream": [{ "name": "raw.orders", "distance": 1 }],
                "answer": "public.orders on Orders DB is built from raw.orders, which is late by 2 hours.",
            },
        ],
    });
    let api = Api::answering(200, route_answer);
    let answer = run(
        &api,
        &api_key(),
        GET_DATA_TABLE_LINEAGE_TOOL_NAME,
        json!({ "table": "public.orders", "depth": 9 }),
    )
    .await?
    .map_err(|failure| failure.message)?;
    assert_eq!(
        api.sent(),
        vec![(
            "/api/data-observability/tables/lineage/answer".to_owned(),
            json!({ "table": "public.orders", "depth": 5 }),
            vec![("apikey".to_owned(), API_KEY.to_owned())],
        )]
    );
    assert_eq!(
        answer,
        json!({
            "success": true,
            "operation": "get_data_table_lineage",
            "table": "public.orders",
            "depth": 5,
            "matches": 1,
            "tables": [{
                "dataAssetId": "a1111111-1111-4111-8111-111111111111",
                "name": "public.orders",
                "database": "Orders DB",
            }],
            "message": "public.orders on Orders DB is built from raw.orders, which is late by 2 hours.",
        })
    );

    // Three steps each way when none is asked for; a refusal is the route's.
    let api = Api::answering(
        403,
        json!({ "error": "You do not have permission to read Data Observability." }),
    );
    let refused = run(
        &api,
        &api_key(),
        GET_DATA_TABLE_LINEAGE_TOOL_NAME,
        json!({ "table": "orders" }),
    )
    .await?
    .err()
    .ok_or("a refused read was answered")?;
    assert_eq!(api.sent()[0].1, json!({ "table": "orders", "depth": 3 }));
    assert_eq!(refused.status_code, Some(403));
    assert!(
        refused
            .message
            .contains("You do not have permission to read Data Observability."),
        "{}",
        refused.message
    );
    // No table: nothing is asked.
    let api = Api::answering(200, json!({ "tables": [] }));
    let refused = run(
        &api,
        &api_key(),
        GET_DATA_TABLE_LINEAGE_TOOL_NAME,
        json!({ "depth": 2 }),
    )
    .await?
    .err()
    .ok_or("a call without a table was answered")?;
    assert_eq!(refused.message, "'table' is required.");
    assert!(api.sent().is_empty());
    Ok(())
}
