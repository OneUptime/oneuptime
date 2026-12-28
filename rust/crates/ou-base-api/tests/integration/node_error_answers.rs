//! What the API answers each kind of error with, held to what Node answers it with.
//!
//! Node answers an error one of two ways. A route hands its own, and its service's, to
//! `next(err)`, which `StartServer.expressErrorHandler` answers: the reason in `error`, beside
//! what the exception adds (`getErrorDetails`), and a failure that is not one of OneUptime's
//! exceptions as unexplained. `UserMiddleware` and `McpDelegationAuthorization` answer their
//! own refusals (`Response.sendErrorResponse`): the reason in `message`.
//! `fixtures/node_error_answers.json` is what each answered every exception with, with and
//! without a request id to refer to.

use crate::base_api_security_matrix::FailingMarkdownResolver;
use async_trait::async_trait;
use axum::body::Body;
use axum::Router;
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::router::{
    middleware_error_answer, route_error_answer, BaseApiConfig, BaseApiRouter,
};
use ou_base_api::{
    resolve_caller, resolve_user_middleware, AuthRefusal, AuthRequestInput, AuthResolver,
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan, RefusedBy,
    ResolvedApiKey, SsoCheckStatus, UserSessionClaims,
};
use ou_db_pg::{
    DbError, InMemoryPgExecutor, PgDriverErrorInfo, PgServiceConfig, TakenBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::find_pg_table;
use ou_wire::WireErrorResponse;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

/// Who holds a taken name or value, as the case gives it to Node's exception (`NameHolder`).
fn holder_of(case: &Value) -> Option<TakenBy> {
    let holder = case.get("holder")?;
    Some(TakenBy {
        is_archived: holder["isArchived"] == true,
        id: holder["id"].as_str().map(str::to_string),
    })
}

/// The Rust error each of Node's exceptions stands for.
fn error_of(case: &Value) -> Result<DbError, String> {
    let message = case["message"].as_str().ok_or("no message")?.to_string();
    // A unique index's columns and name are the server's own: never answered.
    let key_columns = vec!["projectId".to_string(), "name".to_string()];
    let constraint = Some("UQ_project_name".to_string());
    Ok(match case["kind"].as_str().ok_or("no kind")? {
        "BadData" => DbError::BadData(message),
        "NameTaken" => DbError::NameTaken {
            message,
            key_columns,
            constraint,
            taken_by: holder_of(case).map(Box::new),
        },
        "ValueTaken" => DbError::ValueTaken {
            message,
            key_columns,
            constraint,
            field: case["field"].as_str().map(str::to_string),
            taken_by: holder_of(case).map(Box::new),
        },
        "NotAuthenticated" => DbError::NotAuthenticated(message),
        "PaymentRequired" => DbError::PaymentRequired(message),
        "Forbidden" => DbError::Forbidden(message),
        "NotFound" => DbError::NotFound(message),
        "TenantNotFound" => DbError::TenantNotFound(message),
        "SsoRequired" => DbError::SsoRequired(message),
        "Conflict" => DbError::Conflict(message),
        "NotAuthorized" => DbError::NotAuthorized(message),
        "TooManyRequests" => DbError::TooManyRequests(message),
        "ServiceUnavailable" => DbError::ServiceUnavailable(message),
        "QueryTimeout" => DbError::QueryTimeout(message),
        // What the database driver said, and a server error that says nothing.
        "Database" | "ServerError" => DbError::Database(message),
        other => return Err(format!("no Rust error stands for {other}")),
    })
}

/// An answer as the fixture keeps Node's: its status, its headers and its body.
fn as_answer(wire: WireErrorResponse) -> Value {
    let headers = match wire.retry_after {
        Some(seconds) => json!({ "retry-after": seconds }),
        None => json!({}),
    };
    json!({ "status": wire.status, "headers": headers, "body": Value::Object(wire.body) })
}

#[test]
fn every_error_is_answered_as_node_answers_it() -> Result<(), Box<dyn Error>> {
    let answers: Value = serde_json::from_str(include_str!("../fixtures/node_error_answers.json"))?;
    let cases = answers["answers"].as_array().ok_or("no answers")?;
    // Every kind, each with a request id to refer to and without one; and a name or value
    // whose holder is known, archived or not, readable or not (#15074).
    assert_eq!(cases.len(), 42);
    for case in cases {
        let error = error_of(case)?;
        let request_id = case["requestId"].as_str();
        assert_eq!(
            as_answer(route_error_answer(&error, request_id)),
            case["route"],
            "{}, through next(err)",
            case["name"]
        );
        let mut expected = case["middleware"].clone();
        if case["kind"] == "Database" {
            // Node's middleware showed what the driver said. This server keeps it in its log
            // here as well, and answers as it does through next(err).
            expected["body"]["message"] = case["route"]["body"]["error"].clone();
        }
        assert_eq!(
            as_answer(middleware_error_answer(&error, request_id)),
            expected,
            "{}, from the middleware",
            case["name"]
        );
    }
    Ok(())
}

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MEMBER: &str = "55555555-5555-4555-8555-555555555555";
const RECORD: &str = "66666666-6666-4666-8666-666666666666";
const REQUEST_ID: &str = "4f9c1a2b-7d3e-4c5f-8a6b-9e0d1c2b3a4f";
/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";
/// `MultiTenantQuery.WITH_PROJECT_MESSAGE`.
const WITH_PROJECT: &str = "A request is made in one project, or across all of your projects with the 'is-multi-tenant-query' header - not both. Please leave out the header to work in the project this request names, or the project ID to read across your projects.";
/// What `UserMiddleware` answers a token that is no session's.
const INVALID_ACCESS_TOKEN: &str = "AccessToken is invalid or expired. Please refresh your token.";

/// A server whose plans cannot be told: everything else as `InMemoryAuthResolver` says.
struct PlanUntold(InMemoryAuthResolver);

#[async_trait]
impl AuthResolver for PlanUntold {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.0.is_mcp_oauth_enabled().await
    }
    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError> {
        self.0.verify_mcp_delegation(raw_token).await
    }
    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        self.0.resolve_api_key(key_uuid).await
    }
    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError> {
        self.0.resolve_user_session(raw_token).await
    }
    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        self.0.is_user_blocked(user_id).await
    }
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        self.0.get_project(project_id).await
    }
    async fn get_current_plan(&self, _project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        Err(DbError::BadData("Plan ID is invalid".to_string()))
    }
    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        self.0.check_project_sso(user_id, project_id, headers).await
    }
    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        self.0.get_user_global_permissions(user_id).await
    }
    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        self.0
            .get_user_tenant_permissions(user_id, project_id)
            .await
    }
    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        self.0.get_user_team_ids(user_id, project_id).await
    }
}

/// A server with one project, `MEMBER` its owner, and the token that signs `MEMBER` in.
fn identities() -> Result<(InMemoryAuthResolver, String), Box<dyn Error>> {
    let auth = InMemoryAuthResolver::new(concat!("node-", "error-", "answers"));
    auth.add_project(ProjectAuthState {
        project_id: PROJECT.into(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: MEMBER.into(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok((auth, format!("Bearer {token}")))
}

fn router(exec: &Arc<InMemoryPgExecutor>, auth: Arc<dyn AuthResolver>) -> Router {
    BaseApiRouter::build(BaseApiConfig {
        executor: exec.clone(),
        auth_resolver: auth,
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: Some(Arc::new(FailingMarkdownResolver)),
        mount_prefix: "/api".to_string(),
    })
}

/// What `app` answers a request, its status and its body.
async fn answer(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = match body {
        Some(body) => {
            request = request.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&body)?)
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(request.body(body)?).await?;
    let status = response.status();
    let raw = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&raw)?))
}

#[tokio::test]
async fn a_refusal_is_answered_by_whoever_refuses_it_in_node() -> Result<(), Box<dyn Error>> {
    let (auth, member) = identities()?;
    let exec = Arc::new(InMemoryPgExecutor::new());
    let app = router(&exec, Arc::new(auth));
    let count = "/api/incident/count";
    let anyone: Value = json!({});

    // UserMiddleware answers what it refuses a session for.
    assert_eq!(
        answer(
            &app,
            Method::POST,
            count,
            &[("authorization", "Bearer not-a-token")],
            Some(anyone.clone())
        )
        .await?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": INVALID_ACCESS_TOKEN })
        )
    );
    assert_eq!(
        answer(
            &app,
            Method::POST,
            count,
            &[
                ("authorization", &member),
                ("tenantid", PROJECT),
                ("is-multi-tenant-query", "true"),
            ],
            Some(anyone.clone()),
        )
        .await?,
        (StatusCode::BAD_REQUEST, json!({ "message": WITH_PROJECT }))
    );
    // So does McpDelegationAuthorization.
    let (status, refused) = answer(
        &app,
        Method::POST,
        count,
        &[("x-oneuptime-mcp-delegation", "not-a-token")],
        Some(anyone.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        refused["message"].is_string() && refused.get("error").is_none(),
        "{refused}"
    );

    // ProjectMiddleware hands what it refuses a key for to next(err).
    assert_eq!(
        answer(
            &app,
            Method::POST,
            count,
            &[("apikey", "not-a-key")],
            Some(anyone.clone())
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid API Key" })
        )
    );
    // A request made by no one passes the middleware; what the route refuses it is answered
    // through next(err), where E2E's Api/UnauthenticatedAccess reads it.
    for (uri, credentials) in [
        ("/api/incident/get-list", vec![]),
        (count, vec![("tenantid", PROJECT)]),
    ] {
        let (status, refused) =
            answer(&app, Method::POST, uri, &credentials, Some(anyone.clone())).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        assert!(
            refused["error"].is_string() && refused.get("message").is_none(),
            "{uri} {refused}"
        );
    }
    assert_eq!(
        answer(
            &app,
            Method::GET,
            &format!("/api/incident/{RECORD}/markdown-files"),
            &[],
            None
        )
        .await?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "error": AUTHENTICATION_REQUIRED })
        )
    );
    // Unless the route runs behind requireUserAuthentication, which answers it.
    assert_eq!(
        answer(
            &app,
            Method::POST,
            &format!("/api/status-page-group/{RECORD}/move"),
            &[],
            Some(json!({ "placeOfId": RECORD })),
        )
        .await?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED })
        )
    );
    assert_eq!(
        answer(
            &app,
            Method::POST,
            "/api/incident/record-ownership",
            &[],
            Some(json!({ "ids": [RECORD] })),
        )
        .await?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED })
        )
    );

    // CommonAPI refuses a request held to a plan that cannot be told through next(err).
    let (auth, member) = identities()?;
    let app = router(&exec, Arc::new(PlanUntold(auth)));
    assert_eq!(
        answer(
            &app,
            Method::POST,
            count,
            &[("authorization", &member), ("tenantid", PROJECT)],
            Some(anyone),
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Plan ID is invalid" })
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_request_in_an_api_keys_project_that_asks_across_projects_is_refused_before_its_plan(
) -> Result<(), Box<dyn Error>> {
    let (auth, _) = identities()?;
    let key = Uuid::new_v4();
    auth.add_project_api_key(
        key,
        PROJECT,
        RECORD,
        "Deploys",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let key = key.to_string();
    // The key's project is held to a plan that cannot be told, which refuses whatever reads it.
    let exec = Arc::new(InMemoryPgExecutor::new());
    let app = router(&exec, Arc::new(PlanUntold(auth)));
    let count = "/api/incident/count";

    // CommonAPI refuses the key's project and the header together through next(err), before it
    // reads the plan.
    assert_eq!(
        answer(
            &app,
            Method::POST,
            count,
            &[("apikey", &key), ("is-multi-tenant-query", "true")],
            Some(json!({})),
        )
        .await?,
        (StatusCode::BAD_REQUEST, json!({ "error": WITH_PROJECT }))
    );
    // Without the header, the plan is read.
    assert_eq!(
        answer(
            &app,
            Method::POST,
            count,
            &[("apikey", &key)],
            Some(json!({}))
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Plan ID is invalid" })
        )
    );
    Ok(())
}

#[tokio::test]
async fn what_the_database_said_is_kept_from_the_answer() -> Result<(), Box<dyn Error>> {
    let (auth, member) = identities()?;
    let exec = Arc::new(InMemoryPgExecutor::new());
    let app = router(&exec, Arc::new(auth));
    exec.inject_next_driver_error(PgDriverErrorInfo {
        code: Some("XX000".into()),
        message: "connection terminated unexpectedly".into(),
        detail: None,
        table: None,
        constraint: None,
    });
    let answered = answer(
        &app,
        Method::POST,
        "/api/incident/count",
        &[
            ("authorization", &member),
            ("tenantid", PROJECT),
            ("x-request-id", REQUEST_ID),
        ],
        Some(json!({})),
    )
    .await?;
    let answers: Value = serde_json::from_str(include_str!("../fixtures/node_error_answers.json"))?;
    let node = answers["answers"]
        .as_array()
        .ok_or("no answers")?
        .iter()
        .find(|case| case["kind"] == "Database" && case["requestId"] == REQUEST_ID)
        .ok_or("no database failure")?;
    assert_eq!(answered.0.as_u16(), node["route"]["status"]);
    assert_eq!(answered.1, node["route"]["body"]);
    Ok(())
}

#[tokio::test]
async fn a_text_too_long_is_refused_with_the_name_of_its_field() -> Result<(), Box<dyn Error>> {
    let (auth, member) = identities()?;
    let exec = Arc::new(InMemoryPgExecutor::new());
    let app = router(&exec, Arc::new(auth));
    let headers = [("authorization", member.as_str()), ("tenantid", PROJECT)];
    for (kind, field, longest) in [
        ("Label", "name", 100),
        ("Monitor", "name", 100),
        ("Team", "name", 100),
        ("ApiKey", "name", 100),
        ("Incident", "title", 500),
    ] {
        let path = find_pg_table(kind)
            .and_then(|table| table.crud_api_path)
            .ok_or(kind)?;
        let record = json!({ "_id": RECORD, "projectId": PROJECT, field: "as it was" });
        exec.seed_row(kind, record.as_object().cloned().unwrap_or_default());
        let body = json!({ "data": { field: "a".repeat(longest + 1) } });
        let refused = (
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("{field} length cannot be more than {longest} characters") }),
        );
        for (method, uri) in [
            (Method::POST, format!("/api{path}")),
            (Method::PUT, format!("/api{path}/{RECORD}")),
        ] {
            let answered = answer(&app, method.clone(), &uri, &headers, Some(body.clone())).await?;
            assert_eq!(answered, refused, "{method} {uri}");
        }
    }
    Ok(())
}

/// A request with `headers` and nothing else.
fn request_with(headers: &[(&'static str, &str)]) -> Result<AuthRequestInput, Box<dyn Error>> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.insert(*name, value.parse()?);
    }
    Ok(AuthRequestInput {
        path_params: HashMap::new(),
        query_params: HashMap::new(),
        headers: map,
        body: None,
    })
}

#[tokio::test]
async fn the_middleware_alone_reads_no_plan_and_lets_anyone_through() -> Result<(), Box<dyn Error>>
{
    let (auth, member) = identities()?;
    let resolver = PlanUntold(auth);
    let refusal = |refusal: AuthRefusal| format!("{refusal:?}");

    // Someone in a project whose plan cannot be told: UserMiddleware lets them through, and
    // CommonAPI refuses them through next(err).
    let in_project = request_with(&[("authorization", &member), ("tenantid", PROJECT)])?;
    let props = resolve_user_middleware(&resolver, &in_project)
        .await
        .map_err(refusal)?;
    assert_eq!(props.user_id.as_deref(), Some(MEMBER));
    assert_eq!(
        resolve_caller(&resolver, &in_project).await.err(),
        Some(AuthRefusal::by_error_handler(DbError::BadData(
            "Plan ID is invalid".to_string()
        )))
    );

    // A request made by no one, naming a project there is none of: the middleware lets it
    // through as Public, its project unread; CommonAPI's read of it refuses.
    let nowhere = "77777777-7777-4777-8777-777777777777";
    let anyone = request_with(&[("tenantid", nowhere)])?;
    let props = resolve_user_middleware(&resolver, &anyone)
        .await
        .map_err(refusal)?;
    assert!(props.is_anonymous());
    assert_eq!(props.tenant_id.as_deref(), Some(nowhere));
    let refused = resolve_caller(&resolver, &anyone)
        .await
        .err()
        .ok_or("let through")?;
    assert_eq!(refused.refused_by, RefusedBy::ErrorHandler);
    assert!(
        matches!(refused.error, DbError::TenantNotFound(_)),
        "{refused:?}"
    );
    Ok(())
}
