//! Routes served with the shipped caller resolver: a caller is who its
//! credentials say, never who its headers claim to be.

mod common;

use axum::http::{Method, StatusCode};
use axum::Router;
use common::{ndjson, send_json, MockClickHouse, TEST_TENANT_ID};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::scope::NO_RESOURCE_ID;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const USER: &str = "22222222-2222-2222-2222-222222222222";

fn resolver() -> Arc<InMemoryAuthResolver> {
    let resolver = InMemoryAuthResolver::new(concat!("analytics", "-callers-", "signing"));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    Arc::new(resolver)
}

fn router_with(
    mock: &MockClickHouse,
    resolver: Arc<InMemoryAuthResolver>,
) -> Result<Router, Box<dyn std::error::Error>> {
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let callers = Arc::new(AuthenticatedCallers::new(resolver));
    Ok(analytics_router(Arc::new(AnalyticsApiState::new(
        client, callers,
    ))))
}

fn grant(permission: &str, label_ids: &[&str]) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: label_ids.iter().map(ToString::to_string).collect(),
        is_block_permission: false,
        scope: None,
        team_id: None,
        team_name: None,
    }
}

fn access(rows: Vec<UserPermission>) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: rows,
        is_sso_sign_in_awaited: false,
    }
}

/// A member of the test project holding `rows`, and their bearer header.
fn member_session(
    resolver: &InMemoryAuthResolver,
    rows: Vec<UserPermission>,
) -> Result<String, Box<dyn std::error::Error>> {
    resolver.set_user_global_permissions(
        USER,
        UserGlobalAccessPermission {
            project_ids: vec![TEST_TENANT_ID.to_string()],
            ..UserGlobalAccessPermission::default()
        },
    );
    resolver.set_user_tenant_permissions(USER, TEST_TENANT_ID, access(rows), Vec::new());
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

fn path_of(table: &str) -> Result<&'static str, Box<dyn std::error::Error>> {
    Ok(find_ch_table(table)
        .and_then(|t| t.crud_api_path)
        .ok_or("the table has a route")?)
}

#[tokio::test]
async fn headers_that_claim_a_caller_are_not_believed() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let router = router_with(&mock, resolver())?;
    let logs = format!("{}/get-list", path_of("LogItemV3")?);
    for claimed in [
        vec![("tenantid", TEST_TENANT_ID), ("x-ou-is-root", "true")],
        vec![
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-is-master-admin", "true"),
        ],
        vec![
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-user-id", USER),
            ("x-ou-permissions", "ProjectOwner"),
        ],
    ] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            &logs,
            &claimed,
            Some(json!({"query": {}})),
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        let body: Value = serde_json::from_str(&body)?;
        // The analytics database refuses it, and Node's next(err) answers in "error".
        assert_eq!(
            body["error"],
            json!("Authentication required. Please sign in to access this resource.")
        );
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_project_api_key_reads_its_project_and_a_read_only_one_writes_nothing() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let key = Uuid::new_v4();
    resolver.add_project_api_key(
        key,
        TEST_TENANT_ID,
        Uuid::new_v4().to_string(),
        "Grafana",
        access(vec![grant("ProjectMember", &[])]),
        true,
    );
    let router = router_with(&mock, resolver)?;
    let key_text = key.to_string();
    let logs = path_of("LogItemV3")?;

    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{logs}/get-list"),
        &[("apikey", key_text.as_str())],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(sent.contains(TEST_TENANT_ID), "{sent}");

    // Sent as a bearer token, as Grafana sends it, the key is the same caller.
    let bearer = format!("Bearer {key_text}");
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{logs}/count"),
        &[("authorization", bearer.as_str())],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let before = mock.request_count();
    let (status, body) = send_json(
        &router,
        Method::DELETE,
        &format!("{logs}/row-1"),
        &[("apikey", key_text.as_str())],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(mock.request_count(), before);
    Ok(())
}

#[tokio::test]
async fn an_unknown_api_key_is_refused_as_node_refuses_it() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[]))).await?;
    let router = router_with(&mock, resolver())?;
    let key = Uuid::new_v4().to_string();
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{}/get-list", path_of("LogItemV3")?),
        &[("apikey", key.as_str()), ("x-ou-is-root", "true")],
        Some(json!({"query": {}})),
    )
    .await?;
    assert!(status.is_client_error(), "{status}: {body}");
    // UserMiddleware's own refusal (Response.sendErrorResponse): "message".
    let body: Value = serde_json::from_str(&body)?;
    assert!(body["message"].is_string(), "{body}");
    assert!(body.get("error").is_none(), "{body}");
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_grant_limited_to_labels_reaches_nothing_yet() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let bearer = member_session(&resolver, vec![grant("ProjectMember", &["label-1"])])?;
    let router = router_with(&mock, resolver)?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{}/get-list", path_of("LogItemV3")?),
        &[
            ("authorization", bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_member_reads_no_span_while_restricted_ai_services_are_unknown() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "span-1"})]))).await?;
    let resolver = resolver();
    let spans = format!("{}/get-list", path_of("SpanItemV3")?);

    let member = member_session(&resolver, vec![grant("ProjectMember", &[])])?;
    let router = router_with(&mock, Arc::clone(&resolver))?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        &spans,
        &[
            ("authorization", member.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(sent.contains(NO_RESOURCE_ID), "{sent}");

    let owner = member_session(&resolver, vec![grant("ProjectOwner", &[])])?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        &spans,
        &[
            ("authorization", owner.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(!sent.contains(NO_RESOURCE_ID), "{sent}");
    Ok(())
}
