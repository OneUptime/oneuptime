//! Adding an email address, an SMS, call or WhatsApp number or an incoming call number sends
//! its first code at once, so each add is counted before it is made: five of one kind in a
//! project in a quarter of an hour, then the create is refused and nothing is added (Node's
//! `VerificationCodeRateLimit.checkAddAllowed`).

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_auth::request_origin::RequestOriginReader;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, NotificationMethodAddLimit,
    ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    InMemoryPgExecutor, PgServiceConfig, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_security::{
    ClientIpResolver, InMemoryRateLimitStore, VerificationCodeRateLimit,
    VerificationCodeRateLimitConfig,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MEMBER: &str = "55555555-5555-4555-8555-555555555555";
const MEMBERSHIP: &str = "66666666-6666-4666-8666-666666666666";

/// The server over `exec`, counting adds as production does, where `MEMBER` signs in with a
/// session and belongs to `PROJECT`.
async fn server(
    exec: &Arc<InMemoryPgExecutor>,
) -> Result<(Router, String), Box<dyn std::error::Error>> {
    let resolver = InMemoryAuthResolver::new("method-adds-secret");
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        MEMBER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        },
    );
    resolver.set_user_tenant_permissions(
        MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("Viewer")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: MEMBER.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let adds = NotificationMethodAddLimit::new(
        Arc::new(VerificationCodeRateLimit::new(
            Arc::new(InMemoryRateLimitStore::new()),
            VerificationCodeRateLimitConfig::default(),
        )),
        ClientIpResolver::new(1),
    );
    let router = BaseApiRouter::build_with_create_gate(
        BaseApiConfig {
            executor: exec.clone(),
            auth_resolver: Arc::new(resolver),
            service_config: PgServiceConfig::default(),
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        },
        Arc::new(adds),
        RequestOriginReader::default(),
    );
    Ok((router, token))
}

/// An add the member makes in `PROJECT` from `address`: the answer's status, its `Retry-After`
/// and its body.
async fn add(
    app: &Router,
    token: Option<&str>,
    path: &str,
    address: &str,
) -> Result<(StatusCode, Option<String>, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", address)
        .header("tenantid", PROJECT);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = json!({ "data": { "userId": MEMBER } });
    let answer = app
        .clone()
        .oneshot(request.body(Body::from(serde_json::to_vec(&body)?))?)
        .await?;
    let status = answer.status();
    let retry_after = answer
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let bytes = answer.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, retry_after, body))
}

#[tokio::test]
async fn a_sixth_number_of_one_kind_in_a_quarter_of_an_hour_is_refused_and_not_added() -> TestResult
{
    let exec = Arc::new(InMemoryPgExecutor::new());
    let membership = json!({
        "_id": MEMBERSHIP, "projectId": PROJECT, "userId": MEMBER, "hasAcceptedInvitation": true
    });
    exec.seed_row("TeamMember", membership.as_object().cloned().ok_or("row")?);
    let (app, token) = server(&exec).await?;

    for n in 1..=5 {
        let (status, _, body) = add(&app, Some(&token), "/api/user-sms", "203.0.113.7").await?;
        assert_eq!(status, StatusCode::OK, "add {n}: {body}");
    }
    assert_eq!(exec.all_rows("UserSMS").len(), 5);

    // The sixth, from another address too, is refused before anything is added or sent.
    let (status, retry_after, body) =
        add(&app, Some(&token), "/api/user-sms", "198.51.100.9").await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(
        body["error"],
        "Too many notification methods added. Please try again later."
    );
    let wait: u64 = retry_after.ok_or("no Retry-After")?.parse()?;
    assert!((1..=900).contains(&wait), "Retry-After {wait}");
    assert_eq!(exec.all_rows("UserSMS").len(), 5);

    // Another kind of method is counted on its own, and a table that sends no code never is.
    let (status, _, body) = add(&app, Some(&token), "/api/user-email", "203.0.113.7").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    for n in 1..=7 {
        let (status, _, body) = add(&app, Some(&token), "/api/user-push", "203.0.113.7").await?;
        assert_eq!(status, StatusCode::OK, "push {n}: {body}");
    }

    // A create that names no person is refused by the create itself and counts for no one.
    for _ in 0..3 {
        let (status, _, body) = add(&app, None, "/api/user-call", "203.0.113.7").await?;
        assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
        assert_ne!(status, StatusCode::OK, "{body}");
    }
    assert!(exec.all_rows("UserCall").is_empty());
    Ok(())
}
