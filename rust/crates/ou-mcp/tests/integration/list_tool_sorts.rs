//! The `sort` of a list tool reaches the API with its columns in the order the call names them
//! (#20048): the API sorts by the first, and by the next where the first is the same.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::{Json, Router};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    InMemoryPgExecutor, PgService, PgServiceConfig, UserPermission, UserTenantAccessPermission,
};
use ou_mcp::*;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";
const KEY: Uuid = Uuid::from_u128(0xb222_2222_2222_4222_8222_2222_2222_2222);

const INCIDENTS: &str = r#"{"title":"ASC","createdAt":"DESC","_id":"ASC"}"#;
const LOGS: &str = r#"{"time":"DESC","severityText":"ASC"}"#;

/// The MCP endpoint over an API that keeps the text of what it is asked, and has no records.
fn mcp(asked: &Arc<Mutex<Vec<String>>>) -> Router {
    let asked = Arc::clone(asked);
    let api = Router::new().fallback(move |body: String| {
        asked.lock().push(body);
        async { Json(json!({ "data": [], "count": 0, "skip": 0, "limit": 10 })) }
    });
    let resolver = InMemoryAuthResolver::new("list-tool-sorts-signing-key");
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_owned(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let member = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectMember")],
        is_sso_sign_in_awaited: false,
    };
    let key_id = Uuid::nil().to_string();
    resolver.add_project_api_key(KEY, PROJECT, key_id, "Agent", member, true);
    let auth: Arc<dyn AuthResolver> = Arc::new(resolver);

    let service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    let backend =
        PgMcpBackend::new(Arc::new(service)).with_api_client(Arc::new(RouterApiClient::over(api)));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    build_router(Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(backend),
        Arc::new(PgApiKeyVerifier::new(auth)),
    )))
}

/// The message that calls `tool` with `arguments`, both as a client writes them.
fn call(id: u32, tool: &str, arguments: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
    )
}

#[tokio::test]
async fn a_list_is_sorted_by_the_columns_in_the_order_the_call_names_them() -> TestResult {
    let incidents = format!(r#"{{"limit":5,"sort":{INCIDENTS}}}"#);
    let logs = format!(r#"{{"sort":{LOGS},"limit":5}}"#);
    let read_tool = format!(r#"{{"tool":"list_incidents","arguments":{incidents}}}"#);
    let batch = [
        call(1, "list_logs", &logs),
        call(2, "oneuptime_help", "{}"),
        call(3, "list_incidents", &incidents),
    ];
    let cases = [
        (call(1, "list_incidents", &incidents), vec![INCIDENTS]),
        (call(1, "list_logs", &logs), vec![LOGS]),
        (
            call(1, "oneuptime_call_read_tool", &read_tool),
            vec![INCIDENTS],
        ),
        (format!("[{}]", batch.join(",")), vec![LOGS, INCIDENTS]),
    ];
    for (message, sorts) in cases {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let request = Request::builder()
            .method(Method::POST)
            .uri("/mcp?toolsets=all")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(HEADER_X_API_KEY, KEY.to_string())
            .body(Body::from(message.clone()))?;
        let answer = mcp(&asked).oneshot(request).await?;
        assert_eq!(answer.status(), StatusCode::OK, "{message}");
        let asked = asked.lock().clone();
        assert_eq!(asked.len(), sorts.len(), "{message}: {asked:?}");
        for (body, sort) in asked.iter().zip(sorts) {
            assert!(body.contains(&format!(r#""sort":{sort}"#)), "{body}");
            let body: Value = serde_json::from_str(body)?;
            assert_eq!(body["limit"], json!(5), "{body}");
            assert_eq!(body["readableColumnsOnly"], json!(true), "{body}");
        }
    }
    Ok(())
}
