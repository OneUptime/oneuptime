//! Adding an email address, an SMS, call or WhatsApp number or an incoming call number sends
//! its first code at once, so each add is counted before it is made: five of one kind in a
//! project in a quarter of an hour, then the create is refused and nothing is added (Node's
//! `VerificationCodeRateLimit.checkAddAllowed`).

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiRouter, BaseApiState, InMemoryAuthResolver, NotificationMethodAddLimit,
    ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    InMemoryPgExecutor, PgService, PgServiceConfig, PlanType, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_security::{
    ClientIpResolver, InMemoryRateLimitStore, VerificationCodeRateLimit,
    VerificationCodeRateLimitConfig,
};
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MEMBER: &str = "55555555-5555-4555-8555-555555555555";
const MEMBERSHIP: &str = "66666666-6666-4666-8666-666666666666";

/// The server over `exec`, counting adds by `limits` and telling clients apart as `clients` does,
/// where `MEMBER` signs in with a session and belongs to `PROJECT`.
async fn server(
    exec: &Arc<InMemoryPgExecutor>,
    limits: VerificationCodeRateLimitConfig,
    clients: ClientIpResolver,
) -> Result<(Router, String), Box<dyn std::error::Error>> {
    let membership = json!({
        "_id": MEMBERSHIP, "projectId": PROJECT, "userId": MEMBER, "hasAcceptedInvitation": true
    });
    exec.seed_row("TeamMember", membership.as_object().cloned().ok_or("row")?);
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
            limits,
        )),
        clients,
    );
    let service = PgService::new(exec.clone(), PgServiceConfig::default());
    let state =
        BaseApiState::new(Arc::new(service), Arc::new(resolver)).with_create_gate(Arc::new(adds));
    Ok((BaseApiRouter::build_on(state, "/api"), token))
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
    let limits = VerificationCodeRateLimitConfig::default();
    let (app, token) = server(&exec, limits, ClientIpResolver::new(1)).await?;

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

/// Without a proxy in front, the client of a request is the address of its connection.
#[tokio::test]
async fn without_a_proxy_every_address_has_an_allowance_of_its_own() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let mut limits = VerificationCodeRateLimitConfig::default();
    limits.add.per_ip_limit = 2;
    let (app, token) = server(&exec, limits, ClientIpResolver::new(0)).await?;
    let add = |path: &'static str, peer: &'static str| {
        let (app, token) = (&app, &token);
        async move {
            let body = json!({ "data": { "userId": MEMBER } });
            let request = Request::post(path)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("tenantid", PROJECT)
                .extension(ConnectInfo(SocketAddr::new(
                    peer.parse::<IpAddr>()?,
                    40_000,
                )))
                .body(Body::from(body.to_string()))?;
            let answer = app.clone().oneshot(request).await?;
            Ok::<_, Box<dyn std::error::Error>>(answer.status())
        }
    };

    for path in ["/api/user-sms", "/api/user-call"] {
        assert_eq!(add(path, "203.0.113.7").await?, StatusCode::OK, "{path}");
    }
    let third = add("/api/user-email", "203.0.113.7").await?;
    assert_eq!(third, StatusCode::TOO_MANY_REQUESTS);
    let of_another = add("/api/user-email", "198.51.100.9").await?;
    assert_eq!(of_another, StatusCode::OK);
    Ok(())
}
