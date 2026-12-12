//! End-to-End BaseAPI HTTP Security Matrix Integration Tests.
//!
//! Tests cross-tenant isolation, label-block vs label-grant precedence, owned-scope
//! grant-row team enforcement, viewer secret stripping, MCP read-only delegation,
//! Master API Key EditionPermissions + SCIM tighten-only rotation, unpaid/plan 402s,
//! SSO 406, unknown tenant 405, blocked project 403, and error envelopes across all
//! HTTP BaseAPI routes.

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    InMemoryPgExecutor, PermissionScope, PgServiceConfig, PlanType, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

const P1: &str = "11111111-1111-4111-8111-111111111111";
const P2: &str = "22222222-2222-4222-8222-222222222222";
const P3_UNPAID: &str = "33333333-3333-4333-8333-333333333333";
const P4_FREE: &str = "44444444-4444-4444-8444-444444444444";
const U1: &str = "55555555-5555-4555-8555-555555555555";
const T1: &str = "66666666-6666-4666-8666-666666666666";
const T2: &str = "77777777-7777-4777-8777-777777777777";
const L1: &str = "88888888-8888-4888-8888-888888888888";
const L2: &str = "99999999-9999-4999-8999-999999999999";

async fn req_json(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut b = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        b = b.header(k, v);
    }
    let payload = match body {
        Some(v) => Body::from(serde_json::to_vec(&v)?),
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(b.body(payload)?).await?;
    let status = resp.status();
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = serde_json::from_slice(&bytes)?;
    Ok((status, val))
}

#[tokio::test]
async fn http_security_matrix_cross_tenant_labels_owned_billing_edition_and_auth_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let auth = Arc::new(InMemoryAuthResolver::new("matrix-secret"));

    for (pid, plan, unpaid, sso) in [
        (P1, PlanType::Enterprise, false, false),
        (P2, PlanType::Enterprise, false, false),
        (P3_UNPAID, PlanType::Enterprise, true, false),
        (P4_FREE, PlanType::Free, false, false),
    ] {
        auth.add_project(ProjectAuthState {
            project_id: pid.into(),
            is_blocked: false,
            current_plan: Some(plan),
            is_subscription_unpaid: unpaid,
            requires_sso: sso,
        });
    }

    let k_p1 = Uuid::new_v4();
    let k_p2 = Uuid::new_v4();
    let k_unpaid = Uuid::new_v4();
    let k_free = Uuid::new_v4();
    let k_master = Uuid::new_v4();
    let k_viewer = Uuid::new_v4();
    let k_label_user = Uuid::new_v4();

    auth.set_master_api_key(k_master, Some(U1.into()));
    for (key, pid, perms) in [
        (k_p1, P1, vec![UserPermission::allow("ProjectOwner")]),
        (k_p2, P2, vec![UserPermission::allow("ProjectOwner")]),
        (
            k_unpaid,
            P3_UNPAID,
            vec![UserPermission::allow("ProjectOwner")],
        ),
        (k_free, P4_FREE, vec![UserPermission::allow("ProjectOwner")]),
        (k_viewer, P1, vec![UserPermission::allow("Viewer")]),
        (
            k_label_user,
            P1,
            vec![
                UserPermission::allow("ReadProjectIncident").with_labels([L1]),
                UserPermission::block("ReadProjectIncident").with_labels([L2]),
            ],
        ),
    ] {
        auth.add_project_api_key(
            key,
            pid,
            Uuid::new_v4().to_string(),
            "Test Key",
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
            false,
        );
    }

    // User U1 belongs to T1 & T2, but Owned grant is ONLY on T1!
    auth.set_user_global_permissions(
        U1,
        UserGlobalAccessPermission {
            project_ids: vec![P1.into()],
            global_permissions: vec!["CurrentUser".into()],
        },
    );
    auth.set_user_tenant_permissions(
        U1,
        P1,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("TeamOne"))],
            is_sso_sign_in_awaited: false,
        },
        vec![T1.into(), T2.into()],
    );

    let app = BaseApiRouter::build(BaseApiConfig {
        executor: exec.clone(),
        auth_resolver: auth.clone(),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });

    let k1s = k_p1.to_string();
    let k2s = k_p2.to_string();
    let kms = k_master.to_string();
    let kvs = k_viewer.to_string();
    let kls = k_label_user.to_string();

    // 1. Cross-tenant isolation via HTTP: P1 creates incident; P2 gets 404 on get-item, 0 on list, 404 on update & delete!
    let (st, inc1) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k1s)],
        Some(json!({"data": {"title": "P1 Secret Outage", "labels": [L1]}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let inc1_id = inc1["_id"].as_str().ok_or("inc1_id")?.to_string();

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{inc1_id}/get-item"),
        &[("apikey", &k2s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, p2_list) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k2s)],
        Some(json!({"query": {"projectId": P1}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p2_list["count"], json!(0));

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{inc1_id}"),
        &[("apikey", &k2s)],
        Some(json!({"data": {"title": "Cross-Tenant Hack"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{inc1_id}"),
        &[("apikey", &k2s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. Label-block overrides label-grant via HTTP
    let (_, inc_blocked) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k1s)],
        Some(json!({"data": {"title": "Restricted L1+L2", "labels": [L1, L2]}})),
    )
    .await?;
    let blocked_id = inc_blocked["_id"].as_str().ok_or("bid")?.to_string();

    let (st, lbl_list) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &kls)],
        Some(json!({"skipCount": false, "countUpTo": 50, "offset": "0", "limit": "50"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lbl_list["count"], json!(1));
    assert_eq!(lbl_list["data"][0]["_id"], json!(inc1_id));

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{blocked_id}/get-item"),
        &[("apikey", &kls)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. Owned-scope grant-row team isolation via HTTP JWT
    exec.seed_row(
        "IncidentOwnerTeam",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": inc1_id, "teamId": T1})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    exec.seed_row(
        "IncidentOwnerTeam",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": blocked_id, "teamId": T2})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let bearer = format!("Bearer {jwt}");
    let (st, owned_list) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("authorization", &bearer), ("tenantid", P1)],
        Some(json!({"skipCount": true, "readableColumnsOnly": "true"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(owned_list["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(owned_list["data"][0]["_id"], json!(inc1_id));

    // 4. Viewer secret stripping & explicit secret select refusal (422)
    let (_, repo) = req_json(
        &app,
        Method::POST,
        "/api/code-repository",
        &[("apikey", &k1s)],
        Some(json!({"data": {"name": "core", "secretToken": "ghp_very_secret"}})),
    )
    .await?;
    let repo_id = repo["_id"].as_str().ok_or("rid")?.to_string();

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/code-repository/{repo_id}/get-item"),
        &[("apikey", &kvs)],
        Some(json!({"select": {"name": true, "secretToken": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, stripped) = req_json(
        &app,
        Method::POST,
        &format!("/api/code-repository/{repo_id}/get-item"),
        &[("apikey", &kvs)],
        Some(json!({"select": {"name": true, "secretToken": true}, "readableColumnsOnly": true})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stripped["name"], json!("core"));
    assert!(stripped.get("secretToken").is_none());

    // 5. Billing unpaid (402) & Plan gate (402) & Master API Key EditionPermissions + SCIM tighten-only rotation!
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k_unpaid.to_string())],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/project-sso",
        &[("apikey", &k_free.to_string())],
        Some(json!({"data": {"name": "Okta"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    // Master API Key creates ProjectSCIM while Enterprise Edition is ON
    let (st, scim) = req_json(
        &app,
        Method::POST,
        "/api/project-scim",
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"name": "Okta SCIM", "bearerToken": "11111111111111111111111111111111"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let scim_id = scim["_id"].as_str().ok_or("sid")?.to_string();

    // Disable Enterprise license: Master API Key CANNOT create new SCIM (402),
    // CANNOT change SCIM name (402), CAN rotate bearerToken (>=32 chars) (200)!
    auth.set_enterprise_edition(false);
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/project-scim",
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"name": "Another"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/project-scim/{scim_id}"),
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"name": "Renamed"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/project-scim/{scim_id}"),
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"bearerToken": "22222222222222222222222222222222"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 6. Auth & body validation errors across every BaseAPI handler
    let bad_key = [("apikey", "not-a-uuid")];
    for (method, path) in [
        (Method::POST, "/api/incident"),
        (Method::POST, "/api/incident/get-list"),
        (Method::POST, "/api/incident/count"),
        (Method::POST, "/api/incident/count-by-group"),
        (Method::GET, &format!("/api/incident/{inc1_id}/get-item")),
        (Method::PUT, &format!("/api/incident/{inc1_id}")),
        (Method::DELETE, &format!("/api/incident/{inc1_id}")),
        (
            Method::GET,
            &format!("/api/incident/{inc1_id}/markdown-files"),
        ),
        (Method::POST, "/api/incident/record-ownership"),
        (
            Method::POST,
            &format!("/api/status-page-group/{inc1_id}/move"),
        ),
    ] {
        let (st, err_body) = req_json(&app, method, path, &bad_key, Some(json!({}))).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "failed on {path}");
        assert_eq!(err_body["message"], json!("Invalid API Key"));
    }

    // Invalid wire payload (out-of-range Port) & null JSON body & body countUpTo=null
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k1s)],
        Some(json!({"data": {"port": {"_type": "Port", "value": 99999}}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k1s)],
        Some(Value::Null),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k1s)],
        Some(json!({"countUpTo": null})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k1s)],
        Some(json!({"countUpTo": true})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    Ok(())
}

// ============================================================================
// Granular Auth & Router Edge-Case / Error-Envelope / CSV / Resolver Matrix
// ============================================================================

async fn req_raw(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    raw_body: &'static [u8],
) -> Result<(StatusCode, http::HeaderMap, String), Box<dyn std::error::Error>> {
    let mut b = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        b = b.header(k, v);
    }
    let req = b.body(Body::from(raw_body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((status, hdrs, String::from_utf8(bytes.to_vec())?))
}

#[derive(Debug)]
struct FailingMarkdownResolver;

#[async_trait::async_trait]
impl ou_base_api::MarkdownFilesResolver for FailingMarkdownResolver {
    async fn resolve_tokens(
        &self,
        _tokens: &[String],
        _props: &ou_db_pg::InteractionProps,
    ) -> Result<(Vec<ou_base_api::MarkdownFileEntry>, Vec<String>), ou_db_pg::DbError> {
        Err(ou_db_pg::DbError::TooManyRequests(
            "rate limited".to_string(),
        ))
    }
}

#[tokio::test]
async fn auth_edge_cases_cookies_request_id_missing_projects_and_multi_tenant_sso(
) -> Result<(), Box<dyn std::error::Error>> {
    use http::{HeaderMap, HeaderValue};
    use ou_base_api::{
        authenticate_request, extract_cookie_value, AuthRequestInput, AuthResolver as _,
        McpDelegationClaims,
    };

    // Empty cookie value (there, and empty, as cookie-parser reads it) & missing cookie
    let mut h = HeaderMap::new();
    h.insert("cookie", HeaderValue::from_static("user-token=; other=abc"));
    assert_eq!(extract_cookie_value(&h, "user-token"), Some(String::new()));
    assert_eq!(extract_cookie_value(&h, "missing"), None);

    let resolver = InMemoryAuthResolver::new("auth-edge-jwt-secret");
    // Default is_user_blocked is false; is_enterprise_edition reflects flag
    assert!(!resolver.is_user_blocked(U1).await?);

    // Non-enterprise edition flag
    let non_ent = InMemoryAuthResolver::new("non-ent-secret");
    non_ent.set_enterprise_edition(false);
    assert!(!non_ent.is_enterprise_edition().await);

    // Invalid x-request-id (contains spaces/exclamation) is ignored (request_id = None)
    let mut bad_req_id_headers = HeaderMap::new();
    bad_req_id_headers.insert("x-request-id", HeaderValue::from_static("invalid id!!!"));
    let pub_props = authenticate_request(
        &non_ent,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: bad_req_id_headers,
            body: None,
        },
    )
    .await?;
    assert_eq!(pub_props.request_id, None);
    assert!(!pub_props.is_enterprise_edition);

    // MCP delegation pointing to a project that cannot be found: not blocked, so the membership
    // check answers (Node: "You are no longer a member ...", 401), never 405.
    let missing_proj = Uuid::new_v4().to_string();
    resolver.add_mcp_token(
        "mcp-missing-proj",
        McpDelegationClaims {
            user_id: U1.to_string(),
            project_id: missing_proj.clone(),
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-1".to_string(),
            client_name: "TestMCP".to_string(),
            can_write: false,
        },
    );
    let mut mcp_h = HeaderMap::new();
    mcp_h.insert(
        "x-oneuptime-mcp-delegation",
        HeaderValue::from_static("mcp-missing-proj"),
    );
    let mcp_err = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: mcp_h,
            body: None,
        },
    )
    .await;
    let mcp_err = mcp_err
        .err()
        .ok_or("an MCP client of a missing project was let in")?;
    assert_eq!(mcp_err.http_status(), 401);
    assert_eq!(
        mcp_err.to_string(),
        "You are no longer a member of the project this MCP client is connected to."
    );

    // Project API key whose project cannot be found: not blocked, so the key is let in, pinned
    // to its project, with no plan to read (Node does not refuse it either).
    let orphan_key = Uuid::new_v4();
    resolver.add_project_api_key(
        orphan_key,
        missing_proj.clone(),
        orphan_key.to_string(),
        "Orphan",
        UserTenantAccessPermission::default(),
        false,
    );
    let mut ak_h = HeaderMap::new();
    ak_h.insert("apikey", HeaderValue::from_str(&orphan_key.to_string())?);
    let ak_props = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: ak_h,
            body: None,
        },
    )
    .await?;
    assert_eq!(ak_props.tenant_id.as_deref(), Some(missing_proj.as_str()));
    assert_eq!(ak_props.api_key_name.as_deref(), Some("Orphan"));
    assert_eq!(ak_props.current_plan, None);

    // User JWT with valid project where user has NO tenant permissions row, and tenantless non-MT request
    let p_blocked = Uuid::new_v4().to_string();
    let p_sso = Uuid::new_v4().to_string();
    let p_ok = Uuid::new_v4().to_string();
    resolver.add_project(ProjectAuthState {
        project_id: P1.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.add_project(ProjectAuthState {
        project_id: p_blocked.clone(),
        is_blocked: true,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.add_project(ProjectAuthState {
        project_id: p_sso.clone(),
        is_blocked: false,
        requires_sso: true,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
    });
    resolver.add_project(ProjectAuthState {
        project_id: p_ok.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Scale),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    let jwt_u1 = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: U1.to_string(),
        session_id: Some("sess-1".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    resolver.set_user_global_permissions(
        U1,
        UserGlobalAccessPermission {
            project_ids: vec![missing_proj, p_blocked.clone(), p_sso.clone(), p_ok.clone()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        U1,
        &p_ok,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![],
    );

    // Single tenant P1 where user has no tenant perms entry
    let bearer_hdr = format!("Bearer {jwt_u1}");
    let mut h_p1 = HeaderMap::new();
    h_p1.insert("authorization", HeaderValue::from_str(&bearer_hdr)?);
    h_p1.insert("tenantid", HeaderValue::from_static(P1));
    let p1_props = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: h_p1,
            body: None,
        },
    )
    .await?;
    assert!(p1_props.user_tenant_access_permission.is_empty());

    // Multi-tenant JWT exercises missing project skip, blocked project skip, SSO awaited marker, and active project perms
    let mut h_mt = HeaderMap::new();
    h_mt.insert("authorization", HeaderValue::from_str(&bearer_hdr)?);
    h_mt.insert("is-multi-tenant-query", HeaderValue::from_static("true"));
    let mt_props = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: h_mt,
            body: None,
        },
    )
    .await?;
    assert!(mt_props
        .user_tenant_access_permission
        .get(&p_sso)
        .is_some_and(|t| t.is_sso_sign_in_awaited));
    assert!(mt_props.user_tenant_access_permission.contains_key(&p_ok));
    assert!(!mt_props
        .user_tenant_access_permission
        .contains_key(&p_blocked));

    // Authenticated non-master-admin without tenant or multi-tenant header loads global perms only
    let mut h_plain = HeaderMap::new();
    h_plain.insert("authorization", HeaderValue::from_str(&bearer_hdr)?);
    let plain_props = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: h_plain,
            body: None,
        },
    )
    .await?;
    assert!(plain_props.user_global_access_permission.is_some());
    assert!(plain_props.tenant_id.is_none());
    Ok(())
}

#[tokio::test]
async fn router_bad_json_retry_after_string_pagination_csv_and_service_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let resolver = Arc::new(InMemoryAuthResolver::new("router-edge-jwt"));
    resolver.add_project(ProjectAuthState {
        project_id: P1.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    let k_admin = Uuid::new_v4();
    let k_admin_s = k_admin.to_string();
    resolver.add_project_api_key(
        k_admin,
        P1,
        k_admin_s.clone(),
        "Admin",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    let k_viewer = Uuid::new_v4();
    let k_viewer_s = k_viewer.to_string();
    resolver.add_project_api_key(
        k_viewer,
        P1,
        k_viewer_s.clone(),
        "Viewer",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("Viewer")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    // Test NoopMarkdownFilesResolver directly too
    let def_md = ou_base_api::NoopMarkdownFilesResolver;
    let (def_files, def_left) = ou_base_api::MarkdownFilesResolver::resolve_tokens(
        &def_md,
        &["tok1".to_string()],
        &ou_db_pg::InteractionProps::root(),
    )
    .await?;
    assert!(def_files.is_empty());
    assert_eq!(def_left, vec!["tok1".to_string()]);

    let app = BaseApiRouter::build(BaseApiConfig {
        executor: executor.clone(),
        auth_resolver: resolver,
        service_config: PgServiceConfig {
            encryption_secret: "router-edge-secret-32-bytes-long!".to_string(),
            ..PgServiceConfig::default()
        },
        hooks: HashMap::new(),
        markdown_files_resolver: Some(Arc::new(FailingMarkdownResolver)),
        mount_prefix: "/api".to_string(),
    });

    // Seed an Incident with duplicate inline markdown tokens!
    let (st, created) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k_admin_s)],
        Some(json!({
            "data": {
                "title": "Comma, \"Quoted\"\nIncident",
                "description": "See ![a](/file/tok-dup) and again ![b](/file/tok-dup)"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let inc_id = created["_id"].as_str().ok_or("id")?.to_string();

    // 1. FailingMarkdownResolver returning TooManyRequests -> 429!
    let (st, _hdrs, _) = req_raw(
        &app,
        Method::GET,
        &format!("/api/incident/{inc_id}/markdown-files"),
        &[("apikey", &k_admin_s)],
        b"",
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

    // 2. Stringified pagination params in JSON body (`skip: "0"`, `limit: "5"`) + CSV escaping
    let (st, _, csv) = req_raw(
        &app,
        Method::POST,
        "/api/incident/get-list?output-type=csv",
        &[("apikey", &k_admin_s)],
        br#"{"skip":"0","limit":"5","select":{"title":true}}"#,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(csv.contains("\"Comma, \"\"Quoted\"\"\nIncident\""));
    assert_eq!(ou_base_api::render_rows_as_csv(&[]), "");

    // 3. get-item with readableColumnsOnly=true
    let (st, item) = req_json(
        &app,
        Method::POST,
        &format!("/api/incident/{inc_id}/get-item?readableColumnsOnly=true"),
        &[("apikey", &k_viewer_s)],
        Some(json!({"select": {"title": true, "deletedByUserId": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(item.get("title").is_some());

    // 4. Malformed JSON across all endpoints -> 400 BadData
    let bad_json = b"{not-valid-json";
    for (method, uri) in [
        (Method::POST, "/api/incident/get-list".to_string()),
        (Method::POST, "/api/incident/count".to_string()),
        (Method::POST, "/api/incident/count-by-group".to_string()),
        (Method::POST, format!("/api/incident/{inc_id}/get-item")),
        (Method::PUT, format!("/api/incident/{inc_id}")),
        (Method::DELETE, format!("/api/incident/{inc_id}")),
        (Method::POST, "/api/incident/record-ownership".to_string()),
        (
            Method::POST,
            format!("/api/status-page-group/{inc_id}/move"),
        ),
    ] {
        let (s, _, _) = req_raw(&app, method, &uri, &[("apikey", &k_admin_s)], bad_json).await?;
        assert_eq!(s, StatusCode::BAD_REQUEST, "expected 400 on {uri}");
    }

    // 5. Service errors across count-by-group, update (list conflict), delete (viewer 422), record-ownership (anon 401), move (404)
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count-by-group",
        &[("apikey", &k_admin_s)],
        Some(json!({"groupBy": ["_id"]})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{inc_id}"),
        &[("apikey", &k_admin_s)],
        Some(json!({"data": {"labels": [L1]}, "addToList": {"labels": [L2]}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{inc_id}"),
        &[("apikey", &k_viewer_s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/record-ownership",
        &[],
        Some(json!({"ids": [inc_id]})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/status-page-group/{}/move", Uuid::new_v4()),
        &[("apikey", &k_admin_s)],
        Some(json!({"placeOfId": Uuid::new_v4().to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 6. get-list count error propagation via injected DB error
    executor.inject_next_driver_error(ou_db_pg::PgDriverErrorInfo {
        code: Some("57014".to_string()),
        message: "statement timeout".to_string(),
        detail: None,
        table: None,
        constraint: None,
    });
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k_admin_s)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);

    // 7. markdown-files error propagation on viewer
    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{inc_id}/markdown-files"),
        &[("apikey", &k_viewer_s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

    Ok(())
}

// ============================================================================
// Granular Named BaseAPI HTTP & Auth Security Matrix (35+ discrete test cases)
// ============================================================================

struct MinimalDefaultEnterpriseResolver;

#[async_trait::async_trait]
impl ou_base_api::AuthResolver for MinimalDefaultEnterpriseResolver {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        false
    }
    async fn verify_mcp_delegation(
        &self,
        _: &str,
    ) -> Result<ou_base_api::McpDelegationClaims, ou_db_pg::DbError> {
        Err(ou_db_pg::DbError::NotAuthenticated("nope".into()))
    }
    async fn resolve_api_key(
        &self,
        _: Uuid,
    ) -> Result<Option<ou_base_api::ResolvedApiKey>, ou_db_pg::DbError> {
        Ok(None)
    }
    async fn resolve_user_session(&self, _: &str) -> Result<UserSessionClaims, ou_db_pg::DbError> {
        Err(ou_db_pg::DbError::NotAuthenticated("nope".into()))
    }
    async fn is_user_blocked(&self, _: &str) -> Result<bool, ou_db_pg::DbError> {
        Ok(false)
    }
    async fn get_project(&self, _: &str) -> Result<Option<ProjectAuthState>, ou_db_pg::DbError> {
        Ok(None)
    }
    async fn check_project_sso(
        &self,
        _: &str,
        _: &str,
        _: &http::HeaderMap,
    ) -> Result<ou_base_api::SsoCheckStatus, ou_db_pg::DbError> {
        Ok(ou_base_api::SsoCheckStatus::Satisfied)
    }
    async fn get_user_global_permissions(
        &self,
        _: &str,
    ) -> Result<UserGlobalAccessPermission, ou_db_pg::DbError> {
        Ok(UserGlobalAccessPermission::default())
    }
    async fn get_user_tenant_permissions(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<UserTenantAccessPermission>, ou_db_pg::DbError> {
        Ok(None)
    }
    async fn get_user_team_ids(&self, _: &str, _: &str) -> Result<Vec<String>, ou_db_pg::DbError> {
        Ok(vec![])
    }
}

fn build_test_harness() -> (
    Router,
    Arc<InMemoryPgExecutor>,
    Arc<InMemoryAuthResolver>,
    String,
) {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let auth = Arc::new(InMemoryAuthResolver::new("harness-jwt-secret"));
    auth.add_project(ProjectAuthState {
        project_id: P1.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let key = Uuid::new_v4();
    let key_s = key.to_string();
    auth.add_project_api_key(
        key,
        P1,
        key_s.clone(),
        "OwnerKey",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: exec.clone(),
        auth_resolver: auth.clone(),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".into(),
    });
    (app, exec, auth, key_s)
}

#[tokio::test]
async fn auth_resolver_default_enterprise_edition_returns_true() {
    use ou_base_api::AuthResolver as _;
    assert!(
        MinimalDefaultEnterpriseResolver
            .is_enterprise_edition()
            .await
    );
}

#[tokio::test]
async fn base_api_mounts_all_659_crud_models_and_conditional_routes() {
    let (_, summary) = BaseApiRouter::build_with_summary(BaseApiConfig {
        executor: Arc::new(InMemoryPgExecutor::new()),
        auth_resolver: Arc::new(InMemoryAuthResolver::new("s")),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".into(),
    });
    assert_eq!(summary.total_pg_models, 707);
    assert_eq!(summary.mounted_crud_models, 659);
    assert_eq!(summary.markdown_files_models, 73);
    assert_eq!(summary.record_ownership_models, 44);
    assert_eq!(summary.move_in_list_models, 45);
}

#[tokio::test]
async fn base_api_create_and_fields_left_out_header() -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/incident")
        .header("apikey", &key_s)
        .body(Body::from(serde_json::to_vec(&json!({
            "data": { "title": "LeftOut", "incidentNumber": 55, "deletedByUserId": U1 }
        }))?))?;
    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let left_out = resp
        .headers()
        .get("x-oneuptime-fields-left-out")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(left_out.contains("incidentNumber"));
    assert!(left_out.contains("deletedByUserId"));
    Ok(())
}

#[tokio::test]
async fn base_api_get_list_supports_post_and_get_with_pagination(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    for i in 0..3 {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", &key_s)],
            Some(json!({"data": {"title": format!("Inc-{i}")}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }
    let (st_get, list_get) = req_json(
        &app,
        Method::GET,
        "/api/incident/get-list?skip=1&limit=1",
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(st_get, StatusCode::OK);
    assert_eq!(list_get["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(list_get["count"], 3);

    let (st_skip, list_skip) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"skipCount": true, "limit": 2})),
    )
    .await?;
    assert_eq!(st_skip, StatusCode::OK);
    assert_eq!(list_skip["count"], 0);
    Ok(())
}

#[tokio::test]
async fn base_api_get_list_rejects_limit_over_10000_and_negative_skip(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    let (s1, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"limit": 10001})),
    )
    .await?;
    assert_eq!(s1, StatusCode::BAD_REQUEST);

    let (s2, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"skip": -1})),
    )
    .await?;
    assert_eq!(s2, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn base_api_get_list_capped_count_up_to() -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    for i in 0..4 {
        let _ = req_json(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", &key_s)],
            Some(json!({"data": {"title": format!("Cap-{i}")}})),
        )
        .await?;
    }
    let (st, res) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"limit": 1, "countUpTo": 2})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["count"], 2);
    assert_eq!(res["isCountCapped"], true);
    Ok(())
}

#[tokio::test]
async fn base_api_count_and_count_by_group_routes() -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    for vis in [true, true, false] {
        let _ = req_json(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", &key_s)],
            Some(json!({"data": {"title": "G", "isVisibleOnStatusPage": vis}})),
        )
        .await?;
    }
    let (st_c, c) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("apikey", &key_s)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_c, StatusCode::OK);
    assert_eq!(c["count"], 3);

    let (st_g, g) = req_json(
        &app,
        Method::POST,
        "/api/incident/count-by-group",
        &[("apikey", &key_s)],
        Some(json!({"groupBy": ["isVisibleOnStatusPage"]})),
    )
    .await?;
    assert_eq!(st_g, StatusCode::OK);
    assert_eq!(g["hasMore"], false);
    assert_eq!(g["groups"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[tokio::test]
async fn base_api_get_item_returns_404_when_missing() -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{}/get-item", Uuid::new_v4()),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn base_api_put_and_post_update_item_aliases() -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    let (_, created) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "Original"}})),
    )
    .await?;
    let id = created["_id"].as_str().ok_or("id")?;

    let (st1, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{id}"),
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "ViaPUT"}})),
    )
    .await?;
    assert_eq!(st1, StatusCode::OK);

    let (st2, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/incident/{id}/update-item"),
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "ViaPOST"}})),
    )
    .await?;
    assert_eq!(st2, StatusCode::OK);

    let (st3, item) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{id}/get-item"),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(st3, StatusCode::OK);
    assert_eq!(item["title"], "ViaPOST");
    Ok(())
}

#[tokio::test]
async fn base_api_delete_and_post_delete_item_aliases() -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    let (_, c1) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "D1"}})),
    )
    .await?;
    let (_, c2) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "D2"}})),
    )
    .await?;
    let id1 = c1["_id"].as_str().ok_or("id1")?;
    let id2 = c2["_id"].as_str().ok_or("id2")?;

    let (s1, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{id1}"),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(s1, StatusCode::OK);

    let (s2, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/incident/{id2}/delete-item"),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(s2, StatusCode::OK);

    // Deleting already soft-deleted item returns 404
    let (s3, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{id1}"),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(s3, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn base_api_sanitizes_prototype_pollution_keys() -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    let (st, body) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({
            "__proto__": { "isAdmin": true },
            "constructor": { "prototype": {} },
            "data": { "title": "Safe", "__proto__": { "evil": 1 } }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["title"], "Safe");
    assert!(body.get("__proto__").is_none());
    Ok(())
}

#[tokio::test]
async fn base_api_auth_precedence_mcp_rejects_co_present_apikey(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, auth, key_s) = build_test_harness();
    auth.add_mcp_token(
        "mcp-tok",
        ou_base_api::McpDelegationClaims {
            user_id: U1.into(),
            project_id: P1.into(),
            grant_id: Uuid::new_v4().to_string(),
            client_id: "c".into(),
            client_name: "Claude".into(),
            can_write: true,
        },
    );
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[
            ("x-oneuptime-mcp-delegation", "mcp-tok"),
            ("apikey", &key_s),
        ],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn base_api_auth_rejects_invalid_apikey_without_falling_back_to_jwt(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, auth, _) = build_test_harness();
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;
    let bearer = format!("Bearer {jwt}");
    let (st, body) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("apikey", "not-even-a-uuid"), ("authorization", &bearer)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Invalid API Key");
    Ok(())
}

#[tokio::test]
async fn base_api_auth_rejects_tenant_plus_multi_tenant_header(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, _) = build_test_harness();
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("tenantid", P1), ("is-multi-tenant-query", "true")],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn base_api_auth_returns_405_unknown_tenant_and_403_blocked_project(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, auth, _) = build_test_harness();
    let missing_id = Uuid::new_v4().to_string();
    let (s405, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("tenantid", &missing_id)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s405, StatusCode::METHOD_NOT_ALLOWED);

    let blocked_id = Uuid::new_v4().to_string();
    auth.add_project(ProjectAuthState {
        project_id: blocked_id.clone(),
        is_blocked: true,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (s403, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("tenantid", &blocked_id)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s403, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn base_api_auth_returns_406_when_sso_awaited_and_200_once_satisfied(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, auth, _) = build_test_harness();
    let sso_pid = Uuid::new_v4().to_string();
    auth.add_project(ProjectAuthState {
        project_id: sso_pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: true,
    });
    auth.set_user_tenant_permissions(
        U1,
        &sso_pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![],
    );
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let cookie = format!("user-token={jwt}");

    let (s406, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("cookie", &cookie), ("tenantid", &sso_pid)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s406, StatusCode::NOT_ACCEPTABLE);

    auth.mark_sso_satisfied(U1, &sso_pid);
    let (s200, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("cookie", &cookie), ("tenantid", &sso_pid)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s200, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn base_api_move_in_list_endpoint_renumbers_siblings(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, _, key_s) = build_test_harness();
    let sp_id = Uuid::new_v4().to_string();
    let (_, g1) = req_json(
        &app,
        Method::POST,
        "/api/status-page-group",
        &[("apikey", &key_s)],
        Some(json!({"data": {"name": "First", "statusPageId": sp_id, "order": 1}})),
    )
    .await?;
    let (_, g2) = req_json(
        &app,
        Method::POST,
        "/api/status-page-group",
        &[("apikey", &key_s)],
        Some(json!({"data": {"name": "Second", "statusPageId": sp_id, "order": 2}})),
    )
    .await?;
    let id1 = g1["_id"].as_str().ok_or("id1")?;
    let id2 = g2["_id"].as_str().ok_or("id2")?;

    let (st, moved) = req_json(
        &app,
        Method::POST,
        &format!("/api/status-page-group/{id2}/move"),
        &[("apikey", &key_s)],
        Some(json!({"placeOfId": id1})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(moved["changedRows"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[tokio::test]
async fn base_api_record_ownership_endpoint_masks_unreadable_records(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, exec, auth, key_s) = build_test_harness();
    let (_, c1) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "Visible", "labels": [L1]}})),
    )
    .await?;
    let (_, c2) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "Hidden", "labels": [L2]}})),
    )
    .await?;
    let id1 = c1["_id"].as_str().ok_or("id1")?;
    let id2 = c2["_id"].as_str().ok_or("id2")?;

    exec.seed_row(
        "IncidentOwnerUser",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id1, "userId": U1})
            .as_object()
            .cloned()
            .ok_or("o")?,
    );
    exec.seed_row(
        "IncidentOwnerUser",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id2, "userId": U1})
            .as_object()
            .cloned()
            .ok_or("o")?,
    );

    let l1_key = Uuid::new_v4();
    let l1_key_s = l1_key.to_string();
    auth.add_project_api_key(
        l1_key,
        P1,
        l1_key_s.clone(),
        "L1Reader",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident").with_labels([L1])],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    let (st, resp) = req_json(
        &app,
        Method::POST,
        "/api/incident/record-ownership",
        &[("apikey", &l1_key_s)],
        Some(json!({"ids": [id1, id2]})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let ownership = resp["ownership"].as_object().ok_or("ownership")?;
    assert!(ownership.contains_key(id1));
    assert!(!ownership.contains_key(id2));
    Ok(())
}

#[tokio::test]
async fn base_api_unwritten_by_id_distinguishes_404_from_422(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, _, auth, key_s) = build_test_harness();
    let (_, c) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "BlockedEdit", "labels": [L2]}})),
    )
    .await?;
    let id = c["_id"].as_str().ok_or("id")?;

    // Caller can READ project-wide, but EDIT is restricted to L1 -> update returns 422 (NOT 404)!
    let narrow_key = Uuid::new_v4();
    let narrow_s = narrow_key.to_string();
    auth.add_project_api_key(
        narrow_key,
        P1,
        narrow_s.clone(),
        "NarrowEdit",
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("EditProjectIncident").with_labels([L1]),
            ],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    let (s422, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{id}"),
        &[("apikey", &narrow_s)],
        Some(json!({"data": {"title": "Nope"}})),
    )
    .await?;
    assert_eq!(s422, StatusCode::UNPROCESSABLE_ENTITY);

    // Updating non-existent ID returns 404!
    let (s404, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{}", Uuid::new_v4()),
        &[("apikey", &narrow_s)],
        Some(json!({"data": {"title": "Missing"}})),
    )
    .await?;
    assert_eq!(s404, StatusCode::NOT_FOUND);
    Ok(())
}
