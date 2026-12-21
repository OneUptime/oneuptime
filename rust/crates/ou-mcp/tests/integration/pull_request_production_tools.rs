//! `watch_pull_request_in_production` and `get_pull_request_production_verdict` (#15895), as
//! Node's `ClosedLoopTools` ran them: each sends its arguments to its route
//! (`POST /api/ai-agent-task-pull-request/watch-pull-request` and `get-production-verdict`,
//! served since #15890 and #15841) with the caller's own credential, and answers with what the
//! route answered: the production summary redacted and a citation that links the repository's
//! page. What the route refuses, the tool refuses, with the route's status and words; what the
//! caller may not do is refused before anything is sent.

use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_mcp::catalog::McpToolFailure;
use ou_mcp::closed_loop_tools::{
    GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME, PRODUCTION_VERDICT_ROUTE,
    WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME, WATCH_PULL_REQUEST_ROUTE,
};
use ou_mcp::*;
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";
const REPOSITORY: &str = "d4444444-4444-4444-8444-444444444444";
const PULL_REQUEST: &str = "e5555555-5555-4555-8555-555555555555";
const EXCEPTION: &str = "f6666666-6666-4666-8666-666666666666";
const DASHBOARD: &str = "https://oneuptime.test/dashboard";
const PULL_REQUEST_URL: &str = "https://github.com/acme/shop/pull/42";

/// One request a tool sent: the route, the body and the headers.
type Sent = (String, Value, Vec<(String, String)>);

/// The app's routes, as far as a tool can tell: each request is kept, and answered with
/// `answer`.
#[derive(Debug)]
struct Route {
    answer: McpApiResponse,
    sent: Mutex<Vec<Sent>>,
}

#[async_trait::async_trait]
impl McpApiClient for Route {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        self.sent.lock().map_err(|error| error.to_string())?.push((
            path.to_owned(),
            body,
            headers.to_vec(),
        ));
        Ok(self.answer.clone())
    }
}

impl Route {
    fn answering(status: u16, body: Value) -> Arc<Self> {
        Arc::new(Self {
            answer: McpApiResponse { status, body },
            sent: Mutex::new(Vec::new()),
        })
    }

    fn sent(&self) -> TestResult<Vec<Sent>> {
        Ok(self.sent.lock().map_err(|error| error.to_string())?.clone())
    }
}

/// A project's API keys: one that may write, and a read-only one.
struct Keys {
    writer: String,
    reader: String,
}

/// The MCP server's backend, whose routes are `route`. Nothing here reads PostgreSQL.
fn backend_on(route: Arc<Route>) -> TestResult<(PgMcpBackend, Keys)> {
    let resolver = Arc::new(InMemoryAuthResolver::new("pull-request-tools-signing-key"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let owner = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectOwner")],
        is_sso_sign_in_awaited: false,
    };
    let keys = Keys {
        writer: Uuid::new_v4().to_string(),
        reader: Uuid::new_v4().to_string(),
    };
    for (key, is_read_only) in [(&keys.writer, false), (&keys.reader, true)] {
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            PROJECT,
            Uuid::new_v4().to_string(),
            "Agent",
            owner.clone(),
            is_read_only,
        );
    }
    let auth: Arc<dyn AuthResolver> = resolver;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let backend = PgMcpBackend::with_auth_resolver(service, auth)
        .with_api_client(route)
        .with_dashboard_base_url(DASHBOARD);
    Ok((backend, keys))
}

/// Calls `tool` with `arguments` as the API key `key`.
async fn call(
    backend: &PgMcpBackend,
    tool: &str,
    key: &str,
    arguments: Value,
) -> TestResult<Result<Value, McpToolFailure>> {
    let catalog = McpCatalog::build_from_schema_ir();
    let descriptor = catalog.find_tool(tool).ok_or(tool)?;
    let ctx = ToolExecutionContext {
        api_key: Some(key.to_owned()),
        can_write: true,
        ..ToolExecutionContext::default()
    };
    let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
    Ok(backend
        .execute_tool_reporting_status(&catalog, descriptor, &arguments, &ctx)
        .await)
}

/// The one request the tool sent, sent with the caller's own key.
fn only_request(route: &Route, key: &str) -> TestResult<(String, Value)> {
    let sent = route.sent()?;
    let [(path, body, headers)] = sent.as_slice() else {
        return Err(format!("one request was to be sent, not {sent:?}").into());
    };
    assert!(
        headers.iter().any(
            |(name, value)| name.eq_ignore_ascii_case(ou_wire::HEADER_API_KEY) && value == key
        ),
        "the request was not sent as the caller: {headers:?}"
    );
    Ok((path.clone(), body.clone()))
}

#[tokio::test]
async fn both_tools_are_offered_with_nodes_names_and_inputs() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let verdict = catalog
        .find_tool(GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME)
        .ok_or("get_pull_request_production_verdict is not offered")?;
    assert_eq!(verdict.access, McpToolAccess::Read);
    assert!(verdict.annotations.read_only_hint);
    let watch = catalog
        .find_tool(WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME)
        .ok_or("watch_pull_request_in_production is not offered")?;
    assert_eq!(watch.access, McpToolAccess::Write);
    assert!(watch.annotations.open_world_hint && watch.annotations.idempotent_hint);
    assert_eq!(
        watch.input_schema["properties"]["checkType"]["enum"],
        json!([
            "Exception",
            "Performance",
            "Recurrence",
            "Telemetry",
            "Profile",
            "LogPattern",
            "MetricHealth",
            "DeployGuardrail"
        ])
    );
    for name in [
        GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME,
        WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME,
    ] {
        assert!(!RETIRED_LEGACY_TOOL_ALIASES.contains(&name), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn the_watch_registers_the_pull_request_through_its_route_as_the_caller() -> TestResult {
    let route = Route::answering(
        200,
        json!({
            "pullRequestId": PULL_REQUEST,
            "codeRepositoryId": REPOSITORY,
            "pullRequestNumber": 42,
            "pullRequestUrl": PULL_REQUEST_URL,
            "pullRequestState": "Open",
            "status": "WaitingForDeploy",
            "productionCheck": "Exception",
            "watchMode": "Exception",
            "postVerdictComment": true,
            "alreadyRegistered": false,
            "productionSummary": "Waiting for the deploy that carries the fix. Reported by ops@acme.test.",
            "mergeCommitSha": "",
        }),
    );
    let (backend, keys) = backend_on(Arc::clone(&route))?;
    let arguments = json!({
        "pullRequestUrl": PULL_REQUEST_URL,
        "checkType": "Exception",
        "exceptionId": EXCEPTION,
        "postVerdictComment": true,
    });
    let answer = call(
        &backend,
        WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME,
        &keys.writer,
        arguments.clone(),
    )
    .await?
    .map_err(|failure| format!("the watch failed: {failure:?}"))?;

    // The route was asked, as the caller, with the tool's arguments as they were given.
    let (path, body) = only_request(&route, &keys.writer)?;
    assert_eq!(path, WATCH_PULL_REQUEST_ROUTE);
    assert_eq!(body, arguments);

    // The answer is the route's, as Node's tool told it.
    assert_eq!(answer["success"], true);
    assert_eq!(answer["tool"], WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME);
    assert_eq!(answer["pullRequestId"], PULL_REQUEST);
    assert_eq!(answer["codeRepositoryId"], REPOSITORY);
    assert_eq!(answer["pullRequestNumber"], 42);
    assert_eq!(answer["pullRequestUrl"], PULL_REQUEST_URL);
    assert_eq!(answer["pullRequestState"], "Open");
    assert_eq!(answer["status"], "WaitingForDeploy");
    assert_eq!(answer["productionCheck"], "Exception");
    assert_eq!(answer["postVerdictComment"], true);
    assert_eq!(answer["alreadyRegistered"], false);
    // The summary leaves out the address it named.
    let summary = answer["productionSummary"]
        .as_str()
        .ok_or("no production summary")?;
    assert!(!summary.contains("ops@acme.test"), "{summary}");
    assert_eq!(answer["redactionCount"], 1);
    // What the route left empty is left out.
    assert_eq!(answer.get("mergeCommitSha"), None);
    assert_eq!(answer.get("mergedAt"), None);
    assert_eq!(
        answer["citation"],
        json!({
            "label": "Watching PR #42 (Exception)",
            "url": format!("{DASHBOARD}/{PROJECT}/code/repository/{REPOSITORY}"),
        })
    );
    Ok(())
}

#[tokio::test]
async fn the_verdict_is_read_through_its_route_by_a_read_only_key() -> TestResult {
    let route = Route::answering(
        200,
        json!({
            "pullRequestId": PULL_REQUEST,
            "pullRequestState": "Merged",
            "status": "Verified",
            "productionStatus": "Verified",
            "productionCheck": "Exception",
            "watchMode": "Exception",
            "productionSummary": "The exception stopped after the deploy.",
            "mergedAt": "2026-12-18T10:00:00.000Z",
            "deployedAt": "2026-12-18T11:00:00.000Z",
            "deployedVersion": "1.2.3",
            "isFinal": true,
        }),
    );
    let (backend, keys) = backend_on(Arc::clone(&route))?;
    let arguments = json!({ "pullRequestId": PULL_REQUEST });
    let answer = call(
        &backend,
        GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME,
        &keys.reader,
        arguments.clone(),
    )
    .await?
    .map_err(|failure| format!("the verdict failed: {failure:?}"))?;

    let (path, body) = only_request(&route, &keys.reader)?;
    assert_eq!(path, PRODUCTION_VERDICT_ROUTE);
    assert_eq!(body, arguments);

    assert_eq!(answer["success"], true);
    assert_eq!(
        answer["tool"],
        GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME
    );
    assert_eq!(answer["pullRequestId"], PULL_REQUEST);
    assert_eq!(answer["status"], "Verified");
    assert_eq!(answer["productionStatus"], "Verified");
    assert_eq!(answer["deployedVersion"], "1.2.3");
    assert_eq!(answer["deployedAt"], "2026-12-18T11:00:00.000Z");
    assert_eq!(
        answer["productionSummary"],
        "The exception stopped after the deploy."
    );
    assert_eq!(answer["isFinal"], true);
    assert_eq!(answer["redactionCount"], 0);
    // No repository or number in the answer: none in the tool's either.
    assert_eq!(answer.get("codeRepositoryId"), None);
    assert_eq!(answer.get("pullRequestNumber"), None);
    // The citation names the pull request by its id, and links Code itself.
    assert_eq!(
        answer["citation"],
        json!({
            "label": format!("PR #{PULL_REQUEST} verdict: Verified"),
            "url": format!("{DASHBOARD}/{PROJECT}/code"),
        })
    );
    Ok(())
}

#[tokio::test]
async fn what_the_route_refuses_the_tool_refuses_in_its_words() -> TestResult {
    let words = "A pull request URL, or a code repository and a pull request number, is required.";
    let route = Route::answering(400, json!({ "message": words }));
    let (backend, keys) = backend_on(Arc::clone(&route))?;
    let failure = match call(
        &backend,
        WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME,
        &keys.writer,
        json!({ "checkType": "Exception" }),
    )
    .await?
    {
        Ok(answer) => return Err(format!("a refused watch answered {answer}").into()),
        Err(failure) => failure,
    };
    assert_eq!(failure.status_code, Some(400), "{failure:?}");
    assert_eq!(failure.message, words);
    assert_eq!(route.sent()?.len(), 1);

    // A refused permission (OneUptime's 422) is told as a 403.
    let words = "You do not have permission to read this pull request.";
    let route = Route::answering(422, json!({ "message": words }));
    let (backend, keys) = backend_on(Arc::clone(&route))?;
    let failure = match call(
        &backend,
        GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME,
        &keys.reader,
        json!({ "pullRequestId": PULL_REQUEST }),
    )
    .await?
    {
        Ok(answer) => return Err(format!("a refused verdict answered {answer}").into()),
        Err(failure) => failure,
    };
    assert_eq!(failure.status_code, Some(403), "{failure:?}");
    assert_eq!(failure.message, words);
    Ok(())
}

#[tokio::test]
async fn what_the_caller_may_not_ask_is_refused_before_anything_is_sent() -> TestResult {
    let route = Route::answering(200, json!({}));
    let (backend, keys) = backend_on(Arc::clone(&route))?;

    // A read-only key reads verdicts, but does not change what OneUptime follows.
    let failure = match call(
        &backend,
        WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME,
        &keys.reader,
        json!({ "pullRequestUrl": PULL_REQUEST_URL }),
    )
    .await?
    {
        Ok(answer) => return Err(format!("a read-only key watched: {answer}").into()),
        Err(failure) => failure,
    };
    assert_eq!(failure.status_code, Some(403), "{failure:?}");

    // An argument neither tool takes.
    let failure = match call(
        &backend,
        GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME,
        &keys.reader,
        json!({ "pullRequestId": PULL_REQUEST, "checkType": "Exception" }),
    )
    .await?
    {
        Ok(answer) => return Err(format!("an unknown argument was taken: {answer}").into()),
        Err(failure) => failure,
    };
    assert_eq!(failure.status_code, Some(400), "{failure:?}");
    assert_eq!(
        failure.message,
        "Unexpected argument(s) for 'get_pull_request_production_verdict': checkType."
    );
    assert!(route.sent()?.is_empty(), "{:?}", route.sent()?);
    Ok(())
}
