//! Live PostgreSQL integration tests for `ou-mcp`:
//! - `PgMcpBackend`: CRUD/list/count/get/create/update/delete over `PgService` with tenant
//!   isolation, RBAC, read-only enforcement, and AlwaysAskWrites protection
//! - `PgApiKeyVerifier`: Master API key + Project API key verification via `PgAuthResolver`
//! - `PgLiveAccessChecker`: active member, blocked user, blocked project, `AuthorizeMcpClient`
//!   team block, and SSO freshness
//! - `PgProjectDirectory`: live project name lookup from `"Project"`
//! - `PgMcpOAuthStore`: full OAuth 2.1 lifecycle over `"McpOAuthClient"`, `"McpOAuthGrant"`,
//!   and `"McpOAuthToken"` (DCR, PKCE auth code single-use & replay revocation, refresh token
//!   rotation + grace period + post-grace replay revocation, revocation endpoint, access token
//!   verification)
//! - `PgMcpAuditStore`: audit persistence over `ou_mcp_audit_log` + full HTTP router end-to-end

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    AuthResolver, McpDelegationClaims, PgAuthResolver, PgAuthSettings, ProjectAuthState,
    ProjectPlan, ResolvedApiKey, SsoCheckStatus, SubscriptionPlan, UserSessionClaims,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_jobs::PgJobQueue;
use ou_mcp::{
    build_router, ApiKeyVerifier, AuthorizeParams, CimdResolver, ClientAuthMethod, ClientMetadata,
    LiveAccessChecker, McpApiClient, McpApiResponse, McpAuditEntry, McpAuditStore, McpCatalog,
    McpOAuthAuthorizationRequest, McpOAuthClientKind, McpOAuthConfig, McpOAuthScope,
    McpOAuthServer, McpOAuthStore, McpOAuthTokenType, McpRateLimiter, McpState, McpToolBackend,
    OAuthGrantRecord, ParamValue, PgApiKeyVerifier, PgLiveAccessChecker, PgMcpAuditStore,
    PgMcpBackend, PgMcpOAuthStore, PgProjectDirectory, Pkce, ProjectDirectory,
    RegisteredOAuthClient, RevocationParams, StoredOAuthToken, TokenEndpointParams,
    ToolExecutionContext, WritePolicy, HEADER_X_API_KEY, REFRESH_REUSE_GRACE_SECS,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn test_pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "mcp-test-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn seed_project_and_user(
    pool: &PgPool,
    project_name: &str,
    slug: &str,
    email: &str,
) -> Result<(Uuid, Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, $2, $3)"#)
        .bind(project_id)
        .bind(project_name)
        .bind(slug)
        .execute(pool)
        .await?;

    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, name, slug) VALUES ($1, 1, $2, 'Alice Eng', $3)"#,
    )
    .bind(user_id)
    .bind(email)
    .bind(format!("user-{}", user_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Admins', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("admins-{}", team_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES ($1, 1, $2, $3, $4, true)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission")
        VALUES ($1, 1, $2, $3, 'ProjectOwner', false)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;

    Ok((project_id, user_id, team_id))
}

#[tokio::test]
async fn pg_mcp_backend_executes_crud_with_tenant_isolation_and_read_only_guards() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_a, user_a, _) =
        seed_project_and_user(&pool, "Alpha", "alpha", "alice@alpha.test").await?;
    let (project_b, _, _) = seed_project_and_user(&pool, "Beta", "beta", "bob@beta.test").await?;

    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));
    let service = test_pg_service(&pool);
    let backend = PgMcpBackend::with_auth_resolver(service, Arc::clone(&resolver));
    let catalog = McpCatalog::build_from_schema_ir();

    let create_label = catalog
        .find_tool("create_label")
        .ok_or("create_label tool missing")?;
    let get_label = catalog
        .find_tool("get_label")
        .ok_or("get_label tool missing")?;
    let list_labels = catalog
        .find_tool("list_labels")
        .ok_or("list_labels tool missing")?;
    let count_labels = catalog
        .find_tool("count_labels")
        .ok_or("count_labels tool missing")?;
    let update_label = catalog
        .find_tool("update_label")
        .ok_or("update_label tool missing")?;
    let delete_label = catalog
        .find_tool("delete_label")
        .ok_or("delete_label tool missing")?;

    let rw_ctx = ToolExecutionContext {
        project_id: Some(project_a.to_string()),
        user_id: Some(user_a.to_string()),
        is_oauth: true,
        mcp_client_id: Some("client-1".to_owned()),
        mcp_client_name: Some("Test Client".to_owned()),
        permissions: vec![UserPermission::allow("ProjectOwner")],
        can_write: true,
        ..ToolExecutionContext::default()
    };

    // 1. Read-only credential cannot create
    let ro_ctx = ToolExecutionContext {
        can_write: false,
        ..rw_ctx.clone()
    };
    let create_args: Map<String, Value> = json!({
        "data": { "name": "Payments", "color": "#ff0000" }
    })
    .as_object()
    .cloned()
    .ok_or("expected object")?;
    assert!(backend
        .execute_tool(&catalog, create_label, &create_args, &ro_ctx)
        .await
        .is_err());

    // 2. Create label in Project A
    let created = backend
        .execute_tool(&catalog, create_label, &create_args, &rw_ctx)
        .await?;
    let label_id = created["_id"]
        .as_str()
        .ok_or("created label missing _id")?
        .to_owned();
    assert_eq!(created["name"], "Payments");

    // 3. Get & List & Count in Project A
    let get_args: Map<String, Value> = json!({ "id": label_id })
        .as_object()
        .cloned()
        .ok_or("obj")?;
    let fetched = backend
        .execute_tool(&catalog, get_label, &get_args, &rw_ctx)
        .await?;
    assert_eq!(fetched["data"]["name"], "Payments");

    let listed = backend
        .execute_tool(&catalog, list_labels, &Map::new(), &rw_ctx)
        .await?;
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["returnedCount"], 1);

    // 3b. OAuth whoami shape + flat-argument create_label
    let whoami_tool = catalog
        .find_tool("oneuptime_whoami")
        .ok_or("oneuptime_whoami missing")?;
    let who = backend
        .execute_tool(&catalog, whoami_tool, &Map::new(), &rw_ctx)
        .await?;
    assert_eq!(who["authentication"], "oauth");
    assert_eq!(who["client"], "Test Client");
    assert_eq!(who["access"], "read-and-write");
    assert_eq!(who["projects"][0]["projectId"], project_a.to_string());

    let flat_args: Map<String, Value> = json!({
        "name": "FlatLabel",
        "color": "#2563eb"
    })
    .as_object()
    .cloned()
    .ok_or("expected object")?;
    let flat_created = backend
        .execute_tool(&catalog, create_label, &flat_args, &rw_ctx)
        .await?;
    assert_eq!(flat_created["name"], "FlatLabel");
    let listed_flat = backend
        .execute_tool(
            &catalog,
            list_labels,
            json!({"query": {"name": "FlatLabel"}})
                .as_object()
                .ok_or("obj")?,
            &rw_ctx,
        )
        .await?;
    assert_eq!(listed_flat["returnedCount"], 1);

    // Clean up extra label so subsequent count assertions see only the original 1 label.
    if let Some(flat_id) = flat_created["_id"].as_str() {
        let del_args: Map<String, Value> =
            json!({ "id": flat_id }).as_object().cloned().ok_or("obj")?;
        backend
            .execute_tool(&catalog, delete_label, &del_args, &rw_ctx)
            .await?;
    }

    let counted = backend
        .execute_tool(&catalog, count_labels, &Map::new(), &rw_ctx)
        .await?;
    assert_eq!(counted["count"], 1);

    // 4. Tenant isolation: Project B cannot see Project A's label!
    let ctx_b = ToolExecutionContext {
        project_id: Some(project_b.to_string()),
        mcp_client_name: Some("Project B Key".to_owned()),
        permissions: vec![UserPermission::allow("ProjectOwner")],
        can_write: true,
        ..ToolExecutionContext::default()
    };
    let count_b = backend
        .execute_tool(&catalog, count_labels, &Map::new(), &ctx_b)
        .await?;
    assert_eq!(count_b["count"], 0);
    assert!(backend
        .execute_tool(&catalog, get_label, &get_args, &ctx_b)
        .await
        .is_err());

    // 5. Update label in Project A
    let update_args: Map<String, Value> = json!({
        "id": label_id,
        "data": { "name": "Payments-US" }
    })
    .as_object()
    .cloned()
    .ok_or("obj")?;
    let updated = backend
        .execute_tool(&catalog, update_label, &update_args, &rw_ctx)
        .await?;
    assert_eq!(updated["name"], "Payments-US");

    // 6. Delete label in Project A
    let deleted = backend
        .execute_tool(&catalog, delete_label, &get_args, &rw_ctx)
        .await?;
    assert_eq!(deleted["deleted"], true);

    let count_after = backend
        .execute_tool(&catalog, count_labels, &Map::new(), &rw_ctx)
        .await?;
    assert_eq!(count_after["count"], 0);

    Ok(())
}

#[tokio::test]
async fn pg_api_key_verifier_live_access_and_project_directory_match_pg_state() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id, team_id) =
        seed_project_and_user(&pool, "Acme Prod", "acme-prod", "ops@acme.test").await?;
    let (other_project, _, _) =
        seed_project_and_user(&pool, "Beta Staging", "beta-stg", "ops@beta.test").await?;

    // Seed a Project API Key + Permission
    let api_key_id = Uuid::new_v4();
    let raw_api_key = Uuid::new_v4();
    let expires_at = Utc::now() + ChronoDuration::days(30);
    sqlx::query(
        r#"
        INSERT INTO "ApiKey" (_id, version, "projectId", name, slug, "apiKey", "expiresAt")
        VALUES ($1, 1, $2, 'CI MCP Key', 'ci-mcp-key', $3, $4)
        "#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind(raw_api_key)
    .bind(expires_at)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "ApiKeyPermission" (_id, version, "projectId", "apiKeyId", permission, "isBlockPermission")
        VALUES ($1, 1, $2, $3, 'ReadIncident', false)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(api_key_id)
    .execute(&pool)
    .await?;

    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));

    // 1. PgApiKeyVerifier
    let verifier = PgApiKeyVerifier::new(Arc::clone(&resolver));
    let verified = verifier
        .verify_api_key(&raw_api_key.to_string())
        .await
        .ok_or("expected valid API key")?;
    assert_eq!(
        verified.project_id.as_deref(),
        Some(project_id.to_string().as_str())
    );
    assert_eq!(verified.key_name, "CI MCP Key");
    assert!(verified
        .permissions
        .iter()
        .any(|row| row.is_allow_row() && row.permission == "ReadIncident"));
    assert!(!verified.is_master_admin);
    assert!(verifier.verify_api_key("not-a-uuid").await.is_none());
    assert!(verifier
        .verify_api_key(&Uuid::new_v4().to_string())
        .await
        .is_none());

    // 2. PgProjectDirectory
    let directory = PgProjectDirectory::new(pool.clone());
    let names = directory
        .project_names(&[
            project_id.to_string(),
            other_project.to_string(),
            Uuid::new_v4().to_string(),
        ])
        .await?;
    assert_eq!(names.len(), 2);
    assert!(names.contains(&(project_id.to_string(), "Acme Prod".to_owned())));
    assert!(names.contains(&(other_project.to_string(), "Beta Staging".to_owned())));

    // 3. PgLiveAccessChecker
    let live = PgLiveAccessChecker::new(pool.clone(), Arc::clone(&resolver));
    let access = live
        .check_live_access(&user_id.to_string(), &project_id.to_string(), None)
        .await?
        .ok_or("expected live access")?;
    assert!(access.allows_mcp());
    assert_eq!(access.user_email, "ops@acme.test");
    assert!(access
        .permissions
        .iter()
        .any(|row| row.is_allow_row() && row.permission == "ProjectOwner"));

    // Non-member of other_project -> allows_mcp() == false
    let non_member = live
        .check_live_access(&user_id.to_string(), &other_project.to_string(), None)
        .await?
        .ok_or("expected standing")?;
    assert!(!non_member.is_project_member);
    assert!(!non_member.allows_mcp());

    // Add an AuthorizeMcpClient BLOCK permission row -> immediately denied (uncached)!
    let fresh_resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));
    sqlx::query(
        r#"
        INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission")
        VALUES ($1, 1, $2, $3, 'AuthorizeMcpClient', true)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let live_after_block = PgLiveAccessChecker::new(pool.clone(), fresh_resolver);
    let blocked_access = live_after_block
        .check_live_access(&user_id.to_string(), &project_id.to_string(), None)
        .await?
        .ok_or("expected standing")?;
    assert!(blocked_access.is_project_member);
    assert!(!blocked_access.has_authorize_mcp_permission);
    assert!(!blocked_access.allows_mcp());

    // Blocked user -> user_active == false
    sqlx::query(r#"UPDATE "User" SET "isBlocked" = true WHERE _id = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await?;
    let blocked_user = live
        .check_live_access(&user_id.to_string(), &project_id.to_string(), None)
        .await?
        .ok_or("expected standing")?;
    assert!(!blocked_user.user_active);
    assert!(!blocked_user.allows_mcp());

    Ok(())
}

#[tokio::test]
async fn pg_oauth_store_and_audit_store_run_full_oauth_and_mcp_lifecycle() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id, _) =
        seed_project_and_user(&pool, "OAuth Co", "oauth-co", "dev@oauth.test").await?;

    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-oauth-signing-key".to_owned(),
    ));
    let live_access = Arc::new(PgLiveAccessChecker::new(
        pool.clone(),
        Arc::clone(&resolver),
    ));
    let oauth_store = Arc::new(PgMcpOAuthStore::new(pool.clone()));
    let audit_store = Arc::new(PgMcpAuditStore::new(pool.clone()));
    audit_store.ensure_schema().await?;

    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
    let oauth = Arc::new(McpOAuthServer::with_store(
        McpOAuthConfig::new("https", "oneuptime.test", "mcp-oauth-signing-key"),
        Arc::new(CimdResolver::new()),
        live_access,
        Arc::new(McpRateLimiter::new(cache)),
        oauth_store,
    ));

    let t0 = Utc::now();

    // 1. Register confidential client -> persisted in "McpOAuthClient"
    let reg = oauth
        .register_client(
            ClientMetadata::parse_registration_request(&json!({
                "client_name": "Claude Desktop",
                "redirect_uris": ["http://127.0.0.1:4321/callback"],
                "token_endpoint_auth_method": "client_secret_basic",
            }))?,
            t0,
        )
        .await?;
    let client_secret = reg.client_secret.clone().ok_or("expected secret")?;
    let basic = format!(
        "Basic {}",
        STANDARD.encode(format!("{}:{client_secret}", reg.client_id))
    );

    let (client_count,): (i64,) =
        sqlx::query_as(r#"SELECT COUNT(*) FROM "McpOAuthClient" WHERE _id = $1"#)
            .bind(Uuid::parse_str(&reg.client_id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(client_count, 1);

    // 2. Authorize + consent -> persisted in "McpOAuthGrant" + "McpOAuthToken"
    let verifier = "a".repeat(64);
    let challenge = Pkce::compute_challenge(&verifier);
    let auth_req = oauth
        .check_authorization(AuthorizeParams {
            response_type: "code".to_owned(),
            client_id: reg.client_id.clone(),
            redirect_uri: "http://127.0.0.1:4321/callback".to_owned(),
            code_challenge: challenge,
            code_challenge_method: "S256".to_owned(),
            scope: ParamValue::Text("mcp:read mcp:write".to_owned()),
            state: ParamValue::Text("csrf-1".to_owned()),
            resource: Some("https://oneuptime.test/mcp".to_owned()),
        })
        .await
        .map_err(|r| format!("{r:?}"))?;

    let code = oauth
        .grant_consent(
            &auth_req,
            &user_id.to_string(),
            &project_id.to_string(),
            auth_req.scopes.clone(),
            None,
            t0,
        )
        .await?;

    // 3. Exchange authorization code for access + refresh tokens
    let tok1 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_owned(),
                code: Some(code.clone()),
                redirect_uri: Some("http://127.0.0.1:4321/callback".to_owned()),
                code_verifier: Some(verifier.clone()),
                ..TokenEndpointParams::default()
            },
            Some(&basic),
            t0,
        )
        .await?;

    // 4. Authenticate access token against live PG
    let principal = oauth
        .authenticate_access_token(&tok1.access_token, t0 + ChronoDuration::seconds(5))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(principal.user_id, user_id.to_string());
    assert_eq!(principal.project_id, project_id.to_string());
    assert!(principal.can_write);

    // 5. Refresh token rotation + reuse inside 60s grace window succeeds
    let tok2 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "refresh_token".to_owned(),
                refresh_token: Some(tok1.refresh_token.clone()),
                ..TokenEndpointParams::default()
            },
            Some(&basic),
            t0 + ChronoDuration::seconds(10),
        )
        .await?;
    assert_ne!(tok2.refresh_token, tok1.refresh_token);

    let tok2_grace = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "refresh_token".to_owned(),
                refresh_token: Some(tok1.refresh_token.clone()),
                ..TokenEndpointParams::default()
            },
            Some(&basic),
            t0 + ChronoDuration::seconds(20),
        )
        .await?;
    assert_ne!(tok2_grace.access_token, tok2.access_token);

    // 6. Replay of consumed refresh token AFTER grace period revokes the entire grant family!
    let replay_time = t0 + ChronoDuration::seconds(10 + REFRESH_REUSE_GRACE_SECS + 5);
    assert!(oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "refresh_token".to_owned(),
                refresh_token: Some(tok1.refresh_token.clone()),
                ..TokenEndpointParams::default()
            },
            Some(&basic),
            replay_time,
        )
        .await
        .is_err());

    // Even the newest access token from that grant is now rejected!
    assert!(oauth
        .authenticate_access_token(&tok2_grace.access_token, replay_time)
        .await
        .is_err());

    // 7. End-to-end HTTP POST /mcp with PgMcpBackend + PgApiKeyVerifier + PgMcpAuditStore
    let api_key_val = Uuid::new_v4();
    let api_key_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "ApiKey" (_id, version, "projectId", name, slug, "apiKey", "expiresAt")
        VALUES ($1, 1, $2, 'HTTP Key', 'http-key', $3, $4)
        "#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind(api_key_val)
    .bind(Utc::now() + ChronoDuration::days(7))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO "ApiKeyPermission" (_id, version, "projectId", "apiKeyId", permission, "isBlockPermission")
        VALUES ($1, 1, $2, $3, 'ProjectOwner', false)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(api_key_id)
    .execute(&pool)
    .await?;

    let state = Arc::new(
        McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            Arc::clone(&oauth),
            WritePolicy::default(),
            Arc::new(PgMcpBackend::with_auth_resolver(
                test_pg_service(&pool),
                Arc::clone(&resolver),
            )),
            Arc::new(PgApiKeyVerifier::new(Arc::clone(&resolver))),
        )
        .with_consent_auth(Arc::clone(&resolver))
        .with_project_directory(Arc::new(PgProjectDirectory::new(pool.clone())))
        .with_audit_store(Arc::clone(&audit_store) as Arc<dyn McpAuditStore>),
    );
    let app = build_router(Arc::clone(&state));

    let rpc = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "count_labels",
            "arguments": {}
        }
    });
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .header(HEADER_X_API_KEY, api_key_val.to_string())
        .body(Body::from(rpc.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&body_bytes)?;
    assert_eq!(parsed["result"]["structuredContent"]["count"], 0);

    // Verify audit entry persisted in PostgreSQL ou_mcp_audit_log!
    let persisted: Vec<McpAuditEntry> = audit_store.list(Some(&project_id.to_string()), 10).await?;
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].tool_name, "count_labels");
    assert!(persisted[0].success);

    // A tool this server does not offer yet answers an error the agent reads: nothing is
    // written, and nothing is recorded as done (#14465).
    let members_before: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "TeamMember""#)
        .fetch_one(&pool)
        .await?;
    let ack = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "invite_people",
            "arguments": { "emails": ["dana@example.test"] }
        }
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(HEADER_X_API_KEY, api_key_val.to_string())
                .body(Body::from(ack.to_string()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let parsed: Value = serde_json::from_slice(&resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(parsed["result"]["isError"], true, "{parsed}");
    assert!(
        parsed["result"]["structuredContent"]["error"]
            .as_str()
            .is_some_and(|e| {
                e.contains(
                    "invite_people sends each invitation in the name of the person signed in",
                )
            }),
        "{parsed}"
    );
    let members_after: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "TeamMember""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(members_before, members_after);
    let persisted: Vec<McpAuditEntry> = audit_store.list(Some(&project_id.to_string()), 10).await?;
    assert!(
        persisted
            .iter()
            .all(|e| e.tool_name != "invite_people" || !e.success),
        "a refused call is never recorded as done"
    );

    // Revocation endpoint on a freshly issued token revokes cleanly
    let code2 = oauth
        .grant_consent(
            &auth_req,
            &user_id.to_string(),
            &project_id.to_string(),
            auth_req.scopes.clone(),
            None,
            replay_time,
        )
        .await?;
    let tok3 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_owned(),
                code: Some(code2),
                redirect_uri: Some("http://127.0.0.1:4321/callback".to_owned()),
                code_verifier: Some(verifier),
                ..TokenEndpointParams::default()
            },
            Some(&basic),
            replay_time,
        )
        .await?;
    oauth
        .revoke_token(
            RevocationParams {
                token: Some(tok3.access_token.clone()),
                ..RevocationParams::default()
            },
            Some(&basic),
        )
        .await?;
    assert!(oauth
        .authenticate_access_token(&tok3.access_token, replay_time)
        .await
        .is_err());

    Ok(())
}

/// What an incident's create was handed beside its record, as its hooks see it: the stand-in
/// for `ou-domain-incidents`' hooks, which add the owners it names, filling in the state those
/// hooks fill in.
#[derive(Debug, Default)]
struct RecordsOwnersPicked {
    initial_state: Mutex<Option<Uuid>>,
    misc: Mutex<Vec<Map<String, Value>>>,
}

#[async_trait]
impl ModelHooks for RecordsOwnersPicked {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.misc.lock().push(create_by.misc_data_props.clone());
        if let Some(state) = *self.initial_state.lock() {
            create_by.data.insert(
                "currentIncidentStateId".to_owned(),
                Value::String(state.to_string()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn pg_mcp_backend_updates_from_top_level_fields_and_hands_owners_to_the_create() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id, team_id) =
        seed_project_and_user(&pool, "Gamma", "gamma", "carol@gamma.test").await?;
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version")
           VALUES ($1, $2, 'Identified', $3, '#dc2626', 1, true, 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("identified-{}", state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, $2, 'Critical', $3, '#dc2626', 1, 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .bind(format!("critical-{}", severity_id.simple()))
    .execute(&pool)
    .await?;

    let picked = Arc::new(RecordsOwnersPicked::default());
    *picked.initial_state.lock() = Some(state_id);
    let mut hooks = PgHookRegistry::new();
    hooks.register("Incident", Arc::clone(&picked) as Arc<dyn ModelHooks>)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "mcp-test-encryption-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));
    let backend = PgMcpBackend::with_auth_resolver(service, resolver);
    let catalog = McpCatalog::build_from_schema_ir();
    let ctx = ToolExecutionContext {
        project_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_oauth: true,
        permissions: vec![UserPermission::allow("ProjectOwner")],
        can_write: true,
        ..ToolExecutionContext::default()
    };
    let args = |value: Value| -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
        Ok(value.as_object().cloned().ok_or("object")?)
    };

    // An update with its fields at the top level, as Node's update tools took them, changes the
    // row: no "data object is required".
    let create_label = catalog.find_tool("create_label").ok_or("create_label")?;
    let update_label = catalog.find_tool("update_label").ok_or("update_label")?;
    let created = backend
        .execute_tool(
            &catalog,
            create_label,
            &args(json!({ "name": "Staging", "color": "#2563eb" }))?,
            &ctx,
        )
        .await?;
    let label_id = Uuid::parse_str(created["_id"].as_str().ok_or("_id")?)?;
    backend
        .execute_tool(
            &catalog,
            update_label,
            &args(json!({ "id": label_id.to_string(), "name": "Staging-EU" }))?,
            &ctx,
        )
        .await?;
    let name: String = sqlx::query_scalar(r#"SELECT "name" FROM "Label" WHERE "_id" = $1"#)
        .bind(label_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(name, "Staging-EU");

    // An agent is answered nothing of what it made that nobody may read.
    let create_tool = catalog
        .find_tool("create_bi_tool")
        .ok_or("create_bi_tool")?;
    let connected = backend
        .execute_tool(
            &catalog,
            create_tool,
            &args(json!({
                "name": "Reports", "tool": "Metabase", "credentials": "{\"apiKey\":\"not-read-again\"}",
            }))?,
            &ctx,
        )
        .await?;
    assert_eq!(connected["name"], "Reports");
    assert_eq!(connected.get("credentials"), None);

    // An incident's create takes its owners beside its fields and hands them to the create as
    // its misc data, where the incident's hooks add them; they are not written as columns.
    let create_incident = catalog
        .find_tool("create_incident")
        .ok_or("create_incident")?;
    let incident = backend
        .execute_tool(
            &catalog,
            create_incident,
            &args(json!({
                "title": "Checkout is down",
                "incidentSeverityId": severity_id.to_string(),
                "ownerUsers": [user_id.to_string()],
                "ownerTeams": [team_id.to_string()],
            }))?,
            &ctx,
        )
        .await?;
    let incident_id = Uuid::parse_str(incident["_id"].as_str().ok_or("_id")?)?;
    let title: String = sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = $1"#)
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(title, "Checkout is down");
    assert_eq!(
        picked.misc.lock().last().cloned().map(Value::Object),
        Some(json!({
            "ownerUsers": [user_id.to_string()],
            "ownerTeams": [team_id.to_string()],
        }))
    );

    // An owner that is not an ID is refused before anything is written.
    let before: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    let refused = backend
        .execute_tool(
            &catalog,
            create_incident,
            &args(json!({
                "data": { "title": "Second", "incidentSeverityId": severity_id.to_string() },
                "ownerUsers": ["alice@gamma.test"],
            }))?,
            &ctx,
        )
        .await
        .err()
        .ok_or("an owner that is no ID was taken")?;
    assert!(refused.contains("Invalid ownerUsers entry 'alice@gamma.test'"));
    let after: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(before, after);
    Ok(())
}

/// A state, severity or other row of an ordered list, seeded for the workflow tools.
async fn seed_list_row(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    order: i16,
    flag: Option<&str>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let flag_column = flag.map(|f| format!(r#", "{f}""#)).unwrap_or_default();
    let flag_value = flag.map(|_| ", true").unwrap_or_default();
    let has_slug = table.ends_with("Severity") || table == "IncidentState";
    let (slug_column, slug_value) = if has_slug {
        (r#", "slug""#, ", $5")
    } else {
        ("", "")
    };
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "color", "order", "version"{slug_column}{flag_column})
           VALUES ($1, $2, $3, '#dc2626', $4, 1{slug_value}{flag_value})"#
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order);
    if has_slug {
        query = query.bind(format!("{}-{}", name.to_lowercase(), id.simple()));
    }
    query.execute(pool).await?;
    Ok(id)
}

#[tokio::test]
async fn pg_mcp_workflow_tools_write_what_the_dashboard_writes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id, _) =
        seed_project_and_user(&pool, "Delta", "delta", "erin@delta.test").await?;
    let (other_project, _, _) =
        seed_project_and_user(&pool, "Omega", "omega", "olaf@omega.test").await?;

    let created = seed_list_row(
        &pool,
        "IncidentState",
        project_id,
        "Identified",
        1,
        Some("isCreatedState"),
    )
    .await?;
    let acknowledged = seed_list_row(
        &pool,
        "IncidentState",
        project_id,
        "Acknowledged",
        2,
        Some("isAcknowledgedState"),
    )
    .await?;
    let investigating =
        seed_list_row(&pool, "IncidentState", project_id, "Investigating", 3, None).await?;
    let resolved = seed_list_row(
        &pool,
        "IncidentState",
        project_id,
        "Resolved",
        4,
        Some("isResolvedState"),
    )
    .await?;
    let critical =
        seed_list_row(&pool, "IncidentSeverity", project_id, "Critical", 1, None).await?;
    let major = seed_list_row(&pool, "IncidentSeverity", project_id, "Major", 2, None).await?;
    let minor = seed_list_row(&pool, "IncidentSeverity", project_id, "Minor", 3, None).await?;
    let incident = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "version")
           VALUES ($1, $2, 'Checkout is down', $3, $4, $5, 1)"#,
    )
    .bind(incident)
    .bind(project_id)
    .bind(format!("checkout-{}", incident.simple()))
    .bind(created)
    .bind(critical)
    .execute(&pool)
    .await?;
    // Another project's incident, in its own state.
    let other_state = seed_list_row(
        &pool,
        "IncidentState",
        other_project,
        "Identified",
        1,
        Some("isCreatedState"),
    )
    .await?;
    let other_severity = seed_list_row(
        &pool,
        "IncidentSeverity",
        other_project,
        "Critical",
        1,
        None,
    )
    .await?;
    let other_incident = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "version")
           VALUES ($1, $2, 'Not yours', $3, $4, $5, 1)"#,
    )
    .bind(other_incident)
    .bind(other_project)
    .bind(format!("not-yours-{}", other_incident.simple()))
    .bind(other_state)
    .bind(other_severity)
    .execute(&pool)
    .await?;

    let alert_created = seed_list_row(
        &pool,
        "AlertState",
        project_id,
        "Created",
        1,
        Some("isCreatedState"),
    )
    .await?;
    let alert_acknowledged = seed_list_row(
        &pool,
        "AlertState",
        project_id,
        "Acknowledged",
        2,
        Some("isAcknowledgedState"),
    )
    .await?;
    let alert_resolved = seed_list_row(
        &pool,
        "AlertState",
        project_id,
        "Resolved",
        3,
        Some("isResolvedState"),
    )
    .await?;
    let alert_severity = seed_list_row(&pool, "AlertSeverity", project_id, "High", 1, None).await?;
    let alert = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "version")
           VALUES ($1, $2, 'Disk is full', $3, $4, 1)"#,
    )
    .bind(alert)
    .bind(project_id)
    .bind(alert_created)
    .bind(alert_severity)
    .execute(&pool)
    .await?;

    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));
    let backend = PgMcpBackend::with_auth_resolver(test_pg_service(&pool), resolver);
    let catalog = McpCatalog::build_from_schema_ir();
    let ctx = ToolExecutionContext {
        project_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_oauth: true,
        permissions: vec![UserPermission::allow("ProjectOwner")],
        can_write: true,
        ..ToolExecutionContext::default()
    };
    let run = |name: &'static str, arguments: Value| {
        let backend = backend.clone();
        let catalog = &catalog;
        let ctx = ctx.clone();
        async move {
            let tool = catalog.find_tool(name).ok_or(name)?;
            let arguments = arguments.as_object().cloned().ok_or("object")?;
            Ok::<_, Box<dyn std::error::Error>>(
                backend.execute_tool(catalog, tool, &arguments, &ctx).await,
            )
        }
    };
    let timeline_states =
        |table: &'static str, column: &'static str, state: &'static str, id: Uuid| {
            let pool = pool.clone();
            async move {
                let sql = format!(
                    r#"SELECT "{state}" FROM "{table}" WHERE "{column}" = $1 ORDER BY "createdAt""#
                );
                sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .fetch_all(&pool)
                    .await
            }
        };

    // Acknowledge writes the incident's state timeline row for the project's Acknowledged state,
    // as the dashboard's button does; its hooks move the incident.
    let answer = run(
        "acknowledge_incident",
        json!({ "incidentId": incident.to_string() }),
    )
    .await??;
    assert_eq!(answer["newState"], "Acknowledged");
    assert_eq!(answer["message"], "Incident moved to state 'Acknowledged'.");
    assert_eq!(
        timeline_states(
            "IncidentStateTimeline",
            "incidentId",
            "incidentStateId",
            incident
        )
        .await?,
        vec![acknowledged]
    );
    let row_project: Uuid = sqlx::query_scalar(
        r#"SELECT "projectId" FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row_project, project_id);

    // An incident in a state after Acknowledged is left as it is, and told so.
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $1 WHERE "_id" = $2"#)
        .bind(investigating)
        .bind(incident)
        .execute(&pool)
        .await?;
    let refused = run(
        "acknowledge_incident",
        json!({ "incidentId": incident.to_string() }),
    )
    .await?
    .err()
    .ok_or("acknowledged twice")?;
    assert_eq!(
        refused,
        format!("Incident {incident} is already acknowledged: it is in 'Investigating', which is 'Acknowledged' or a state after it. It was left as it is.")
    );
    assert_eq!(
        timeline_states(
            "IncidentStateTimeline",
            "incidentId",
            "incidentStateId",
            incident
        )
        .await?,
        vec![acknowledged]
    );

    // Resolve moves it to the Resolved state.
    let answer = run(
        "resolve_incident",
        json!({ "incidentId": incident.to_string() }),
    )
    .await??;
    assert_eq!(answer["newState"], "Resolved");
    assert_eq!(
        timeline_states(
            "IncidentStateTimeline",
            "incidentId",
            "incidentStateId",
            incident
        )
        .await?,
        vec![acknowledged, resolved]
    );

    // Another project's incident is not written to.
    assert!(run(
        "resolve_incident",
        json!({ "incidentId": other_incident.to_string() })
    )
    .await?
    .is_err());
    assert!(timeline_states(
        "IncidentStateTimeline",
        "incidentId",
        "incidentStateId",
        other_incident
    )
    .await?
    .is_empty());

    // Notes: public on the status page, internal otherwise.
    let public = run(
        "add_incident_note",
        json!({ "incidentId": incident.to_string(), "note": "We are on it.", "visibility": "public" }),
    )
    .await??;
    assert_eq!(public["visibility"], "public");
    let internal = run(
        "add_incident_note",
        json!({ "incidentId": incident.to_string(), "note": "Rolled back 4.2." }),
    )
    .await??;
    assert_eq!(internal["visibility"], "internal");
    let public_note: String = sqlx::query_scalar(
        r#"SELECT "note" FROM "IncidentPublicNote" WHERE "incidentId" = $1 AND "_id" = $2"#,
    )
    .bind(incident)
    .bind(Uuid::parse_str(public["noteId"].as_str().ok_or("noteId")?)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(public_note, "We are on it.");
    let internal_note: String =
        sqlx::query_scalar(r#"SELECT "note" FROM "IncidentInternalNote" WHERE "incidentId" = $1"#)
            .bind(incident)
            .fetch_one(&pool)
            .await?;
    assert_eq!(internal_note, "Rolled back 4.2.");

    // Alerts, the same way.
    let answer = run("acknowledge_alert", json!({ "alertId": alert.to_string() })).await??;
    assert_eq!(answer["message"], "Alert moved to state 'Acknowledged'.");
    run("resolve_alert", json!({ "alertId": alert.to_string() })).await??;
    assert_eq!(
        timeline_states("AlertStateTimeline", "alertId", "alertStateId", alert).await?,
        vec![alert_acknowledged, alert_resolved]
    );
    run(
        "add_alert_note",
        json!({ "alertId": alert.to_string(), "note": "Freed 20 GB." }),
    )
    .await??;
    let alert_note: String =
        sqlx::query_scalar(r#"SELECT "note" FROM "AlertInternalNote" WHERE "alertId" = $1"#)
            .bind(alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(alert_note, "Freed 20 GB.");

    // A move takes the other row's place, and the list is numbered from the top again.
    let moved = run(
        "oneuptime_move_in_list",
        json!({ "resource": "Incident Severity", "id": minor.to_string(), "placeOfId": critical.to_string() }),
    )
    .await??;
    assert_eq!(moved["changedRows"].as_array().map(Vec::len), Some(3));
    let orders: Vec<(Uuid, i16)> = sqlx::query_as(
        r#"SELECT "_id", "order" FROM "IncidentSeverity" WHERE "projectId" = $1 ORDER BY "order""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(orders, vec![(minor, 1), (critical, 2), (major, 3)]);

    // A read-only connection writes nothing; an ID that is no UUID is refused in Node's words.
    let read_only = ToolExecutionContext {
        can_write: false,
        ..ctx.clone()
    };
    let tool = catalog
        .find_tool("add_alert_note")
        .ok_or("add_alert_note")?;
    let args = json!({ "alertId": alert.to_string(), "note": "x" })
        .as_object()
        .cloned()
        .ok_or("object")?;
    assert!(backend
        .execute_tool(&catalog, tool, &args, &read_only)
        .await
        .is_err());
    let notes: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AlertInternalNote" WHERE "alertId" = $1"#)
            .bind(alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(notes, 1);
    let refused = run("acknowledge_alert", json!({ "alertId": "ALERT-7" }))
        .await?
        .err()
        .ok_or("no UUID taken")?;
    assert!(refused.starts_with("'alertId' must be a UUID like"));
    Ok(())
}

/// The OneUptime API as a test stands it in: what each call asked for, and one answer for all.
#[derive(Debug)]
struct RecordingApi {
    status: u16,
    body: Value,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl McpApiClient for RecordingApi {
    async fn post_json(
        &self,
        path: &str,
        _body: Value,
        _headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        self.calls.lock().push(path.to_owned());
        Ok(McpApiResponse {
            status: self.status,
            body: self.body.clone(),
        })
    }
}

async fn seed_status_page(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    enable_mcp_server: bool,
    archived: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "enableMcpServer", "isArchived", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
    .bind(enable_mcp_server)
    .bind(archived)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_status_page_domain(
    pool: &PgPool,
    project_id: Uuid,
    status_page_id: Uuid,
    full_domain: &str,
    verified: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let domain_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "slug", "domainVerificationText", "isVerified", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
    )
    .bind(domain_id)
    .bind(project_id)
    .bind(full_domain)
    .bind(format!("domain-{}", domain_id.simple()))
    .bind(format!("oneuptime-verification-{}", domain_id.simple()))
    .bind(verified)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain", "cnameVerificationToken", "version")
           VALUES ($1, $2, $3, $4, '', $5, 'token', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(domain_id)
    .bind(status_page_id)
    .bind(full_domain)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn pg_mcp_public_status_page_tools_read_the_pages_own_routes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, _, _) =
        seed_project_and_user(&pool, "Sigma", "sigma", "sam@sigma.test").await?;
    let open = seed_status_page(&pool, project_id, "Acme", true, false).await?;
    let closed = seed_status_page(&pool, project_id, "Closed", false, false).await?;
    let archived = seed_status_page(&pool, project_id, "Archived", true, true).await?;
    seed_status_page_domain(&pool, project_id, open, "status.acme.test", true).await?;
    seed_status_page_domain(&pool, project_id, open, "status.unverified.test", false).await?;

    let overview =
        json!({ "statusPage": { "name": "Acme" }, "incidents": [{ "title": "Checkout is down" }] });
    let api = Arc::new(RecordingApi {
        status: 200,
        body: overview.clone(),
        calls: Mutex::new(Vec::new()),
    });
    let backend = PgMcpBackend::new(test_pg_service(&pool)).with_api_client(api.clone());
    let catalog = McpCatalog::build_from_schema_ir();
    // Public: no credentials at all.
    let anonymous = ToolExecutionContext::default();
    let run = |backend: &PgMcpBackend, name: &'static str, arguments: Value| {
        let backend = backend.clone();
        let catalog = &catalog;
        let ctx = anonymous.clone();
        async move {
            let tool = catalog.find_tool(name).ok_or(name)?;
            let arguments = arguments.as_object().cloned().ok_or("object")?;
            Ok::<_, Box<dyn std::error::Error>>(
                backend.execute_tool(catalog, tool, &arguments, &ctx).await,
            )
        }
    };

    // The overview is what the page's own route answers, not "Operational" for any address.
    let answer = run(
        &backend,
        "get_public_status_page_overview",
        json!({ "statusPageIdOrDomain": open.to_string() }),
    )
    .await??;
    assert_eq!(answer["operation"], "get_overview");
    assert_eq!(answer["data"], overview);
    let incident = Uuid::new_v4();
    let answer = run(
        &backend,
        "get_public_status_page_incidents",
        json!({ "statusPageIdOrDomain": "status.acme.test", "incidentId": incident.to_string() }),
    )
    .await??;
    assert_eq!(answer["incidentId"], incident.to_string());
    run(
        &backend,
        "get_public_status_page_scheduled_maintenance",
        json!({ "statusPageIdOrDomain": open.to_string() }),
    )
    .await??;
    run(
        &backend,
        "get_public_status_page_announcements",
        json!({ "statusPageIdOrDomain": open.to_string() }),
    )
    .await??;
    assert_eq!(
        api.calls.lock().clone(),
        vec![
            format!("/api/status-page/overview/{open}"),
            format!("/api/status-page/incidents/status.acme.test/{incident}"),
            format!("/api/status-page/scheduled-maintenance-events/{open}"),
            format!("/api/status-page/announcements/{open}"),
        ]
    );

    // A page whose owner turned MCP access off, an archived page, an unverified domain and an
    // address that is no ID nor host name are refused, and their routes are never asked.
    api.calls.lock().clear();
    for (id_or_domain, error) in [
        (closed.to_string(), format!("Status page '{closed}' is not available over MCP.")),
        (archived.to_string(), format!("Status page '{archived}' is not available over MCP.")),
        (
            "status.unverified.test".to_owned(),
            "Status page 'status.unverified.test' is not available over MCP.".to_owned(),
        ),
        (
            "../admin".to_owned(),
            "Invalid statusPageIdOrDomain '../admin': expected a UUID or a domain name like \"status.company.com\".".to_owned(),
        ),
    ] {
        let refused = run(
            &backend,
            "get_public_status_page_overview",
            json!({ "statusPageIdOrDomain": id_or_domain }),
        )
        .await?;
        assert_eq!(refused, Err(error));
    }
    assert!(api.calls.lock().is_empty());

    // What the route refuses is said, never made up.
    let failing =
        PgMcpBackend::new(test_pg_service(&pool)).with_api_client(Arc::new(RecordingApi {
            status: 404,
            body: json!({ "message": "Status Page not found" }),
            calls: Mutex::new(Vec::new()),
        }));
    let refused = run(
        &failing,
        "get_public_status_page_overview",
        json!({ "statusPageIdOrDomain": open.to_string() }),
    )
    .await?;
    assert_eq!(
        refused,
        Err("Failed to execute get_public_status_page_overview: Error: API request failed: 404 - Status Page not found".to_owned())
    );
    let without_api = PgMcpBackend::new(test_pg_service(&pool));
    assert!(run(
        &without_api,
        "get_public_status_page_overview",
        json!({ "statusPageIdOrDomain": open.to_string() }),
    )
    .await?
    .is_err());
    Ok(())
}

/// One permission an API key is given: its name, the label it is limited to, and whether it is a
/// block.
type KeyGrant<'a> = (&'a str, Option<&'a str>, bool);

/// An API key of `project` that holds `grants`: what it is sent as.
async fn seed_api_key(
    pool: &PgPool,
    project: Uuid,
    grants: &[KeyGrant<'_>],
) -> Result<String, sqlx::Error> {
    let (key, secret) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "ApiKey" (_id, version, "projectId", name, slug, "apiKey", "expiresAt")
           VALUES ($1, 1, $2, 'Deploys', $1::text, $3, now() + interval '1 day')"#,
    )
    .bind(key)
    .bind(project)
    .bind(secret)
    .execute(pool)
    .await?;
    for (permission, label, is_block) in grants {
        let grant = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ApiKeyPermission"
                 (_id, version, "projectId", "apiKeyId", permission, "isBlockPermission")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(grant)
        .bind(project)
        .bind(key)
        .bind(permission)
        .bind(is_block)
        .execute(pool)
        .await?;
        if let Some(label) = label {
            sqlx::query(
                r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                   VALUES ($1, $2::uuid)"#,
            )
            .bind(grant)
            .bind(label)
            .execute(pool)
            .await?;
        }
    }
    Ok(secret.to_string())
}

/// The MCP server on `pool`.
fn mcp_server(pool: &PgPool) -> axum::Router {
    mcp_server_writing_through(test_pg_service(pool), pool)
}

/// The MCP server on `pool`, whose tools read and write through `service`.
fn mcp_server_writing_through(service: Arc<PgService>, pool: &PgPool) -> axum::Router {
    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));
    let backend = PgMcpBackend::with_auth_resolver(service, Arc::clone(&resolver))
        .with_dashboard_base_url("https://oneuptime.test/dashboard");
    let config = McpOAuthConfig::new("https", "oneuptime.test", "mcp-test-signing-key");
    let base = McpState::new(config, WritePolicy::default());
    build_router(Arc::new(McpState::with_components(
        Arc::clone(&base.catalog),
        Arc::clone(&base.oauth),
        WritePolicy::default(),
        Arc::new(backend),
        Arc::new(PgApiKeyVerifier::new(resolver)),
    )))
}

/// What `key` is answered when it calls `tool` over `POST /mcp`.
async fn call_tool(
    app: &axum::Router,
    key: &str,
    tool: &str,
    arguments: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    call_tool_as(app, (HEADER_X_API_KEY, key), tool, arguments).await
}

/// What the caller `credential` - a header and its value - names is answered when it calls `tool`
/// over `POST /mcp`.
async fn call_tool_as(
    app: &axum::Router,
    credential: (&str, &str),
    tool: &str,
    arguments: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .header(credential.0, credential.1)
        .body(Body::from(call.to_string()))?;
    let answer = app.clone().oneshot(request).await?;
    assert_eq!(answer.status(), StatusCode::OK);
    let answer: Value = serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
    Ok(answer["result"].clone())
}

/// The names of the on-call policies `key` is listed over MCP.
async fn policies_listed(
    app: &axum::Router,
    key: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let answer = call_tool(app, key, "list_on_call_policies", json!({})).await?;
    let rows = answer["structuredContent"]["data"]
        .as_array()
        .ok_or_else(|| format!("no list in {answer}"))?;
    let mut names: Vec<String> = rows
        .iter()
        .filter_map(|row| row["name"].as_str().map(str::to_owned))
        .collect();
    names.sort();
    Ok(names)
}

/// An API key reaches over MCP the records it reaches on the API: those its labels select, and
/// none a block takes away.
#[tokio::test]
async fn pg_an_api_keys_labels_and_blocks_hold_over_mcp() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, _, _) =
        seed_project_and_user(&pool, "Labels Co", "labels-co", "dev@labels.test").await?;
    let payments = Uuid::new_v4();
    sqlx::query(
        r##"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
            VALUES ($1, 1, $2, 'Payments', 'payments', '#000000')"##,
    )
    .bind(payments)
    .bind(project)
    .execute(&pool)
    .await?;
    let (paying, platform) = (Uuid::new_v4(), Uuid::new_v4());
    for (policy, name) in [(paying, "Payments on call"), (platform, "Platform on call")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" (_id, version, "projectId", name, slug)
               VALUES ($1, 1, $2, $3, $1::text)"#,
        )
        .bind(policy)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(paying)
    .bind(payments)
    .execute(&pool)
    .await?;

    let app = mcp_server(&pool);
    let label = payments.to_string();
    let name_of = |policy: Uuid| {
        sqlx::query_scalar::<_, String>(r#"SELECT name FROM "OnCallDutyPolicy" WHERE _id = $1"#)
            .bind(policy)
            .fetch_one(&pool)
    };

    // A key for the Payments label: it lists, counts, reads and changes what carries it alone.
    let limited = seed_api_key(
        &pool,
        project,
        &[
            ("ReadProjectOnCallDutyPolicy", Some(&label), false),
            ("EditProjectOnCallDutyPolicy", Some(&label), false),
        ],
    )
    .await?;
    assert_eq!(policies_listed(&app, &limited).await?, ["Payments on call"]);
    let counted = call_tool(&app, &limited, "count_on_call_policies", json!({})).await?;
    assert_eq!(counted["structuredContent"]["count"], 1, "{counted}");
    let refused = call_tool(
        &app,
        &limited,
        "get_on_call_policy",
        json!({ "id": platform }),
    )
    .await?;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(!refused.to_string().contains("Platform on call"));
    let rename = |policy: Uuid| json!({ "id": policy, "data": { "name": "Renamed" } });
    let refused = call_tool(&app, &limited, "update_on_call_policy", rename(platform)).await?;
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(name_of(platform).await?, "Platform on call");
    let renamed = call_tool(&app, &limited, "update_on_call_policy", rename(paying)).await?;
    assert_ne!(renamed["isError"], true, "{renamed}");
    assert_eq!(name_of(paying).await?, "Renamed");

    // A key for the whole project, less what carries the label.
    let blocked = seed_api_key(
        &pool,
        project,
        &[
            ("ProjectMember", None, false),
            ("ReadProjectOnCallDutyPolicy", Some(&label), true),
        ],
    )
    .await?;
    assert_eq!(policies_listed(&app, &blocked).await?, ["Platform on call"]);

    // And one for all of it.
    let whole = seed_api_key(&pool, project, &[("ProjectMember", None, false)]).await?;
    assert_eq!(
        policies_listed(&app, &whole).await?,
        ["Platform on call", "Renamed"]
    );
    Ok(())
}

/// The key every token of the SSO scenes is signed with.
const SSO_SIGNING_KEY: &str = "mcp-sso-signing-key";
/// Where the scenes' clients are sent back to.
const SSO_REDIRECT_URI: &str = "http://127.0.0.1:4321/callback";

/// A project whose members connect MCP clients under single sign-on.
struct SsoProject {
    pool: PgPool,
    project: Uuid,
    member: Uuid,
    /// The member's browser session.
    session: String,
    /// The project's own provider.
    provider: Uuid,
}

impl SsoProject {
    async fn seed(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let (project, member, _) =
            seed_project_and_user(&pool, "Signs On", "signs-on", "dev@sso.test").await?;
        let (provider, session) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(r#"UPDATE "Project" SET "requireSsoForLogin" = true WHERE _id = $1"#)
            .bind(project)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectSSO" (_id, version, "projectId", name, description,
                 "digestMethod", "signatureMethod", "issuerURL", "signOnURL", "publicCertificate",
                 "isEnabled")
               VALUES ($1, 1, $2, 'Okta', '', 'SHA256', 'RSA-SHA256', 'https://idp.test',
                 'https://idp.test/sso', 'certificate', true)"#,
        )
        .bind(provider)
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserSession" (_id, version, "userId", "refreshToken",
                 "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2, $1::text, now() + interval '1 day', false)"#,
        )
        .bind(session)
        .bind(member)
        .execute(&pool)
        .await?;
        let session = sign_session_token(
            SSO_SIGNING_KEY,
            &SessionTokenFields {
                user_id: member.to_string(),
                email: "dev@sso.test".to_owned(),
                name: "Dev".to_owned(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            Utc::now().timestamp() - 1,
            900,
        );
        Ok(Self {
            pool,
            project,
            member,
            session,
            provider,
        })
    }

    /// A server of the installation that has read nothing yet.
    fn server(&self) -> (Arc<McpState>, axum::Router) {
        let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
            self.pool.clone(),
            PgAuthSettings::default(),
            SSO_SIGNING_KEY.to_owned(),
        ));
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
        let oauth = Arc::new(McpOAuthServer::with_store(
            McpOAuthConfig::new("https", "oneuptime.test", SSO_SIGNING_KEY),
            Arc::new(CimdResolver::new()),
            Arc::new(PgLiveAccessChecker::new(
                self.pool.clone(),
                Arc::clone(&resolver),
            )),
            Arc::new(McpRateLimiter::new(cache)),
            Arc::new(PgMcpOAuthStore::new(self.pool.clone())),
        ));
        let state = Arc::new(
            McpState::with_components(
                Arc::new(McpCatalog::build_from_schema_ir()),
                oauth,
                WritePolicy::default(),
                Arc::new(PgMcpBackend::with_auth_resolver(
                    test_pg_service(&self.pool),
                    Arc::clone(&resolver),
                )),
                Arc::new(PgApiKeyVerifier::new(Arc::clone(&resolver))),
            )
            .with_consent_auth(resolver)
            .with_project_directory(Arc::new(PgProjectDirectory::new(self.pool.clone()))),
        );
        (Arc::clone(&state), build_router(state))
    }

    /// The cookie of a sign-in with the project's provider that lasts another hour.
    fn sso_cookie(&self) -> Result<String, ou_crypto::CryptoError> {
        let now = Utc::now().timestamp();
        let token = ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": "sso-sign-in",
                "userId": self.member,
                "email": "dev@sso.test",
                "projectId": self.project,
                "ssoProviderId": self.provider,
                "ssoProviderType": "ProjectSSO",
                "iat": now - 1,
                "exp": now + 3600,
            }),
            SSO_SIGNING_KEY,
        )?;
        Ok(format!("sso-{}={token}", self.project))
    }

    /// A client that registered itself.
    async fn client(&self) -> Result<String, Box<dyn std::error::Error>> {
        let (state, _) = self.server();
        let registered = state
            .oauth
            .register_client(
                ClientMetadata::parse_registration_request(&json!({
                    "client_name": "Claude Desktop",
                    "redirect_uris": [SSO_REDIRECT_URI],
                    "token_endpoint_auth_method": "none",
                }))?,
                Utc::now(),
            )
            .await?;
        Ok(registered.client_id)
    }

    /// The member presses Authorize for `client` with `cookies` beside their session, and it
    /// collects its tokens: its access token, or what the approval was refused with.
    async fn connect(
        &self,
        client: &str,
        cookies: &str,
    ) -> Result<Result<String, Value>, Box<dyn std::error::Error>> {
        self.connect_to(client, cookies, McpOAuthScope::Read).await
    }

    /// The same, for a client that asked to `access` the project, and is given that.
    async fn connect_to(
        &self,
        client: &str,
        cookies: &str,
        access: McpOAuthScope,
    ) -> Result<Result<String, Value>, Box<dyn std::error::Error>> {
        let (state, app) = self.server();
        let verifier = "v".repeat(64);
        let ticket = McpOAuthAuthorizationRequest {
            client_id: client.to_owned(),
            client_kind: McpOAuthClientKind::Registered,
            client_name: "Claude Desktop".to_owned(),
            client_uri: None,
            redirect_uri: SSO_REDIRECT_URI.to_owned(),
            code_challenge: Pkce::compute_challenge(&verifier),
            state: None,
            scopes: vec![access],
            resource: state.oauth.config.resource(),
        }
        .to_ticket(SSO_SIGNING_KEY, Utc::now())
        .ok_or("the request is too large to carry")?;
        let access = if access == McpOAuthScope::Write {
            "write"
        } else {
            "read"
        };
        let approve = json!({ "request": ticket, "projectId": self.project, "access": access });
        let approval = Request::builder()
            .method("POST")
            .uri("/mcp/oauth/consent/approve")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, "https://oneuptime.test")
            .header("sec-fetch-site", "same-origin")
            .header(
                header::COOKIE,
                format!("user-token={}; {cookies}", self.session),
            )
            .body(Body::from(approve.to_string()))?;
        let answer = app.oneshot(approval).await?;
        let status = answer.status();
        let answer: Value =
            serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
        if status != StatusCode::OK {
            return Ok(Err(answer));
        }
        let back_to = url::Url::parse(answer["redirectUrl"].as_str().ok_or("no redirect")?)?;
        let code = back_to
            .query_pairs()
            .find(|(name, _)| name == "code")
            .map(|(_, code)| code.into_owned())
            .ok_or("no code")?;
        let tokens = state
            .oauth
            .exchange_token(
                TokenEndpointParams {
                    grant_type: "authorization_code".to_owned(),
                    code: Some(code),
                    code_verifier: Some(verifier),
                    client_id: Some(client.to_owned()),
                    ..TokenEndpointParams::default()
                },
                None,
                Utc::now(),
            )
            .await?;
        Ok(Ok(tokens.access_token))
    }

    /// Whether a server that has read nothing yet lets `token` in.
    async fn lets_in(&self, token: &str) -> bool {
        let (state, _) = self.server();
        let found = state.oauth.authenticate_access_token(token, Utc::now());
        found.await.is_ok()
    }

    async fn run(&self, sql: &'static str, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(sql).bind(id).execute(&self.pool).await?;
        Ok(())
    }
}

/// A client a member connected acts for them as long as the single sign-on they approved it under
/// would let their browser in, and no longer.
#[tokio::test]
async fn pg_a_connected_client_is_held_to_the_sso_sign_in_it_was_approved_under() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let scene = SsoProject::seed(pool).await?;
    let (laptop, desktop) = (scene.client().await?, scene.client().await?);

    // Nobody connects a client without having signed on: the approval names the project, so
    // the sign-in is refused before the approval is read, as Node's UserMiddleware refused it.
    let refused = scene.connect(&laptop, "").await?;
    assert_eq!(
        refused.err().map(|body| body["message"].clone()),
        Some(json!("SSO Authorization Required"))
    );

    // Signed on: the client works, and its grant says which sign-in let it in and until when.
    let signed_on = scene.sso_cookie()?;
    let token = scene
        .connect(&laptop, &signed_on)
        .await?
        .map_err(|body| body.to_string())?;
    assert!(scene.lets_in(&token).await);
    let (kind, provider, lasts): (String, Uuid, bool) = sqlx::query_as(
        r#"SELECT "ssoProviderType", "ssoProviderId",
             "ssoExpiresAt" BETWEEN now() + interval '50 minutes' AND now() + interval '1 hour'
           FROM "McpOAuthGrant" WHERE "clientId" = $1"#,
    )
    .bind(&laptop)
    .fetch_one(&scene.pool)
    .await?;
    assert_eq!(
        (kind.as_str(), provider, lasts),
        ("ProjectSSO", scene.provider, true)
    );

    // Each grant is held to its own sign-in: one of another client that has lapsed, or that
    // none is written down for, lets nobody in beside it.
    let other = scene
        .connect(&desktop, &signed_on)
        .await?
        .map_err(|body| body.to_string())?;
    assert!(scene.lets_in(&other).await);
    for lapsed in ["now() - interval '1 second'", "NULL"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "McpOAuthGrant" SET "ssoExpiresAt" = {lapsed} WHERE "clientId" = $1"#
        )))
        .bind(&desktop)
        .execute(&scene.pool)
        .await?;
        assert!(!scene.lets_in(&other).await, "{lapsed}");
        assert!(scene.lets_in(&token).await);
    }

    // The provider is turned off, is turned on again but ended the sign-ins it had given, or is
    // not the one the project asks for.
    scene
        .run(
            r#"UPDATE "ProjectSSO" SET "isEnabled" = false WHERE _id = $1"#,
            scene.provider,
        )
        .await?;
    assert!(!scene.lets_in(&token).await);
    scene
        .run(
            r#"UPDATE "ProjectSSO" SET "isEnabled" = true, "signInsEndedAt" = now() WHERE _id = $1"#,
            scene.provider,
        )
        .await?;
    assert!(!scene.lets_in(&token).await);
    scene
        .run(
            r#"UPDATE "ProjectSSO" SET "signInsEndedAt" = NULL WHERE _id = $1"#,
            scene.provider,
        )
        .await?;
    assert!(scene.lets_in(&token).await);
    scene
        .run(
            r#"UPDATE "Project" SET "requireSsoWithSsoProviderId" = gen_random_uuid() WHERE _id = $1"#,
            scene.project,
        )
        .await?;
    assert!(!scene.lets_in(&token).await);
    scene
        .run(
            r#"UPDATE "Project" SET "requireSsoWithSsoProviderId" = NULL, "requireSsoForLogin" = false
               WHERE _id = $1"#,
            scene.project,
        )
        .await?;

    // A server that asks everybody to sign on holds grants made before it did to it too; a
    // master admin, who could not mend it otherwise, it does not ask.
    let unasked = scene
        .connect(&desktop, "")
        .await?
        .map_err(|body| body.to_string())?;
    assert!(scene.lets_in(&unasked).await);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "requireSsoForLogin")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, true)
           ON CONFLICT (_id) DO UPDATE SET "requireSsoForLogin" = true"#,
    )
    .execute(&scene.pool)
    .await?;
    assert!(!scene.lets_in(&unasked).await);
    scene
        .run(
            r#"UPDATE "User" SET "isMasterAdmin" = true WHERE _id = $1"#,
            scene.member,
        )
        .await?;
    assert!(scene.lets_in(&unasked).await);
    Ok(())
}

/// Connecting a registered client again replaces what it held, and leaving the project ends
/// every client's access at once, whatever the server still remembers of the person.
#[tokio::test]
async fn pg_a_client_connected_again_replaces_its_access_and_leaving_ends_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let scene = SsoProject::seed(pool).await?;
    scene
        .run(
            r#"UPDATE "Project" SET "requireSsoForLogin" = false WHERE _id = $1"#,
            scene.project,
        )
        .await?;
    let (laptop, desktop) = (scene.client().await?, scene.client().await?);
    let before = scene
        .connect(&laptop, "")
        .await?
        .map_err(|body| body.to_string())?;
    let beside = scene
        .connect(&desktop, "")
        .await?
        .map_err(|body| body.to_string())?;
    assert!(scene.lets_in(&before).await);

    let after = scene
        .connect(&laptop, "")
        .await?
        .map_err(|body| body.to_string())?;
    assert!(
        !scene.lets_in(&before).await,
        "what it held before has gone"
    );
    assert!(scene.lets_in(&after).await);
    assert!(scene.lets_in(&beside).await, "another client keeps its own");

    // A server that has just let the person in, and remembers what they may do there.
    let (state, _) = scene.server();
    let use_it = || state.oauth.authenticate_access_token(&after, Utc::now());
    assert!(use_it().await.is_ok());
    scene
        .run(
            r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = $1"#,
            scene.member,
        )
        .await?;
    assert!(use_it().await.is_err());
    Ok(())
}

/// A block on connecting MCP clients refuses its team's members whatever labels it carries: a
/// grant has none for them to select.
#[tokio::test]
async fn pg_a_labelled_block_on_connecting_clients_refuses_too() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, member, team) =
        seed_project_and_user(&pool, "Blocks", "blocks", "dev@blocks.test").await?;
    let (label, block) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r##"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
            VALUES ($1, 1, $2, 'Payments', 'payments', '#000000')"##,
    )
    .bind(label)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission,
             "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'AuthorizeMcpClient', true)"#,
    )
    .bind(block)
    .bind(project)
    .bind(team)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(block)
    .bind(label)
    .execute(&pool)
    .await?;
    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));
    let access = PgLiveAccessChecker::new(pool, resolver)
        .check_live_access(&member.to_string(), &project.to_string(), None)
        .await?
        .ok_or("no standing")?;
    assert!(access.is_project_member && !access.has_authorize_mcp_permission);
    Ok(())
}

/// What OneUptime asks a person before in every mode, an agent is refused, with the page where
/// the person makes it, and the record stays as it was. Every other write of it goes on.
#[tokio::test]
async fn pg_what_a_person_is_always_asked_is_refused_an_agent() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, _, _) =
        seed_project_and_user(&pool, "Asks First", "asks-first", "dev@asks.test").await?;
    let [label, store, finding, host, setting] = std::array::from_fn(|_| Uuid::new_v4());
    for (sql, id) in [
        (
            r##"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
                VALUES ($1, 1, $2, 'Production', 'production', '#000000')"##,
            label,
        ),
        (
            r#"INSERT INTO "DataStore" (_id, version, "projectId", name, kind, "storeKey", "scanExclusions")
               VALUES ($1, 1, $2, 'Orders', 'PostgreSQL', $1::text, '["public.logs.body"]')"#,
            store,
        ),
        (
            r#"INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier", "aiRemediationMode")
               VALUES ($1, 1, $2, 'db-1', $1::text, 'db-1', 'RequireApproval')"#,
            host,
        ),
        (
            r#"INSERT INTO "DataSecuritySetting" (_id, version, "projectId") VALUES ($1, 1, $2)"#,
            setting,
        ),
    ] {
        sqlx::query(sql)
            .bind(id)
            .bind(project)
            .execute(&pool)
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding"
             (_id, version, "projectId", "dataStoreId", "dataTypeId", "findingKey", location)
           VALUES ($1, 1, $2, $3, 'email', $1::text, 'public.orders.email')"#,
    )
    .bind(finding)
    .bind(project)
    .bind(store)
    .execute(&pool)
    .await?;
    let app = mcp_server(&pool);
    let key = seed_api_key(&pool, project, &[("ProjectOwner", None, false)]).await?;
    let update = |id: Uuid, data: Value| json!({ "id": id, "data": data });
    let state = || async {
        let state: (String, Value, String, bool, bool) = sqlx::query_as(
            r#"SELECT (SELECT name FROM "Label" WHERE "deletedAt" IS NULL AND "projectId" = $1),
                 (SELECT "scanExclusions"::jsonb FROM "DataStore" WHERE "projectId" = $1),
                 (SELECT "aiRemediationMode" FROM "Host" WHERE "projectId" = $1),
                 (SELECT "isSuppressed" FROM "DataStoreFinding" WHERE "projectId" = $1),
                 (SELECT "isConfirmed" FROM "DataStoreFinding" WHERE "projectId" = $1)"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        Ok::<_, sqlx::Error>(json!([state.0, state.1, state.2, state.3, state.4]))
    };
    let before = state().await?;
    assert_eq!(
        before,
        json!([
            "Production",
            ["public.logs.body"],
            "RequireApproval",
            false,
            false
        ])
    );

    let more = json!({ "scanExclusions": ["public.logs.body", "public.orders.email"] });
    let dashboard = format!("https://oneuptime.test/dashboard/{project}");
    for (tool, arguments, page) in [
        (
            "update_label",
            update(label, json!({ "name": "Old" })),
            "settings/labels".to_owned(),
        ),
        (
            "delete_label",
            json!({ "id": label }),
            "settings/labels".to_owned(),
        ),
        (
            "update_data_store",
            update(store, more),
            format!("data-security/stores/{store}/settings"),
        ),
        (
            "update_data_store_finding",
            update(finding, json!({ "isSuppressed": true })),
            format!("data-security/stores/{store}/inside"),
        ),
        (
            "update_host",
            update(host, json!({ "aiRemediationMode": "Automatic" })),
            format!("host/{host}/ai/agent"),
        ),
    ] {
        let refused = call_tool(&app, &key, tool, arguments).await?;
        assert_eq!(refused["isError"], true, "{tool} {refused}");
        let error = refused["structuredContent"]["error"]
            .as_str()
            .unwrap_or_default();
        assert!(
            error.starts_with("Not done: OneUptime asks a person before this, in every mode. "),
            "{tool} {refused}"
        );
        assert!(
            error.contains(&format!("on {dashboard}/{page}, with")),
            "{error}"
        );
    }
    assert_eq!(state().await?, before);

    // Confirming a finding asks only where a Critical issue pages someone.
    let confirm = || update(finding, json!({ "isConfirmed": true }));
    sqlx::query(r#"UPDATE "DataSecuritySetting" SET "raiseAlertsForCriticalIssues" = true"#)
        .execute(&pool)
        .await?;
    let refused = call_tool(&app, &key, "update_data_store_finding", confirm()).await?;
    assert_eq!(refused["isError"], true, "{refused}");
    sqlx::query(r#"UPDATE "DataSecuritySetting" SET "raiseAlertsForCriticalIssues" = false"#)
        .execute(&pool)
        .await?;

    // The same records' other writes: what lets nothing go, and what asks for more care.
    for (tool, arguments) in [
        ("update_label", update(label, json!({ "name": "prod" }))),
        (
            "update_data_store",
            update(store, json!({ "scanExclusions": [] })),
        ),
        (
            "update_host",
            update(host, json!({ "aiRemediationMode": "Disabled" })),
        ),
        ("update_data_store_finding", confirm()),
    ] {
        let done = call_tool(&app, &key, tool, arguments).await?;
        assert_ne!(done["isError"], true, "{tool} {done}");
    }
    assert_eq!(state().await?, json!(["prod", [], "Disabled", false, true]));
    Ok(())
}

/// Whom a record names: what kind of caller, the key's or the connection's ID, and the person.
type By = (Option<String>, Option<Uuid>, Option<Uuid>);

/// A record an agent makes or changes says which API key it came with or, signed in for a person,
/// which connection it was, and the person; and so does the entry in an incident's feed.
#[tokio::test]
async fn pg_what_an_agent_writes_says_which_key_or_connection_wrote_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let scene = SsoProject::seed(pool.clone()).await?;
    let project = scene.project;
    let key = seed_api_key(&pool, project, &[("ProjectOwner", None, false)]).await?;
    let key_id: Uuid = sqlx::query_scalar(r#"SELECT _id FROM "ApiKey" WHERE "apiKey" = $1"#)
        .bind(&key)
        .fetch_one(&pool)
        .await?;
    let client = scene.client().await?;
    let token = scene
        .connect_to(&client, &scene.sso_cookie()?, McpOAuthScope::Write)
        .await?
        .map_err(|body| body.to_string())?;
    let connection: Uuid =
        sqlx::query_scalar(r#"SELECT _id FROM "McpOAuthGrant" WHERE "clientId" = $1"#)
            .bind(&client)
            .fetch_one(&pool)
            .await?;
    let bearer = format!("Bearer {token}");
    let by_key: By = (Some("ApiKey".to_owned()), Some(key_id), None);
    let by_client: By = (
        Some("McpClient".to_owned()),
        Some(connection),
        Some(scene.member),
    );

    let (_, app) = scene.server();
    let agents = [
        ("Keyed", (HEADER_X_API_KEY, key.as_str()), &by_key),
        (
            "Connected",
            (header::AUTHORIZATION.as_str(), bearer.as_str()),
            &by_client,
        ),
    ];
    for (name, credential, _) in &agents {
        let label = json!({ "name": name, "color": "#2563eb" });
        let made = call_tool_as(&app, *credential, "create_label", label).await?;
        assert_ne!(made["isError"], true, "{made}");
    }
    let made_by = |name: &'static str| {
        sqlx::query_as::<_, By>(
            r#"SELECT "createdByActorType", "createdByActorId", "createdByUserId"
               FROM "Label" WHERE name = $1"#,
        )
        .bind(name)
        .fetch_one(&pool)
    };
    let changed_by = |name: &'static str| {
        sqlx::query_as::<_, By>(
            r#"SELECT "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId"
               FROM "Label" WHERE name = $1"#,
        )
        .bind(name)
        .fetch_one(&pool)
    };
    for (name, _, by) in agents {
        assert_eq!(made_by(name).await?, *by);
        assert_eq!(changed_by(name).await?, (None, None, None));
    }
    // Each changes what the other made.
    let labels: Vec<(String, Uuid)> = sqlx::query_as(r#"SELECT name, _id FROM "Label""#)
        .fetch_all(&pool)
        .await?;
    for (name, credential, by) in agents {
        for (other, label) in labels.iter().filter(|(other, _)| other != name) {
            let change = json!({ "id": label, "data": { "description": format!("By {name}") } });
            let changed = call_tool_as(&app, credential, "update_label", change).await?;
            assert_ne!(changed["isError"], true, "{changed}");
            let said = sqlx::query_as::<_, By>(
                r#"SELECT "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId"
                   FROM "Label" WHERE name = $1 AND "lastModifiedAt" IS NOT NULL"#,
            )
            .bind(other);
            assert_eq!(said.fetch_one(&pool).await?, *by);
        }
    }

    // An incident acknowledged with the key: its feed says the key did it.
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_incident_hooks(&mut hooks, &deps)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let app = mcp_server_writing_through(service, &pool);
    let mut states = Vec::new();
    for (name, order, flag) in [
        ("Identified", 1, "isCreatedState"),
        ("Acknowledged", 2, "isAcknowledgedState"),
        ("Resolved", 3, "isResolvedState"),
    ] {
        states.push(seed_list_row(&pool, "IncidentState", project, name, order, Some(flag)).await?);
    }
    let severity = seed_list_row(&pool, "IncidentSeverity", project, "Major", 1, None).await?;
    let incident = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (_id, version, "projectId", title, slug, "currentIncidentStateId",
             "incidentSeverityId")
           VALUES ($1, 1, $2, 'Checkout is down', $1::text, $3, $4)"#,
    )
    .bind(incident)
    .bind(project)
    .bind(states.first())
    .bind(severity)
    .execute(&pool)
    .await?;
    let id = json!({ "incidentId": incident });
    let done = call_tool(&app, &key, "acknowledge_incident", id).await?;
    assert_ne!(done["isError"], true, "{done}");
    let named: Vec<(Option<Uuid>, Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "apiKeyId", "apiKeyName", "userId" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'IncidentStateChanged'"#,
    )
    .bind(incident)
    .fetch_all(&pool)
    .await?;
    assert_eq!(named, [(Some(key_id), Some("Deploys".to_owned()), None)]);
    Ok(())
}

#[derive(Clone, Copy)]
enum FailingResolverMode {
    GlobalPermissions,
    TenantPermissions,
    TeamIds,
    CurrentPlan,
    Project,
}

struct FailingAuthResolver {
    mode: FailingResolverMode,
}

#[async_trait]
impl AuthResolver for FailingAuthResolver {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        true
    }
    async fn verify_mcp_delegation(&self, _raw: &str) -> Result<McpDelegationClaims, DbError> {
        Err(DbError::Database("not used".into()))
    }
    async fn resolve_api_key(&self, _key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        Ok(None)
    }
    async fn resolve_user_session(&self, _raw: &str) -> Result<UserSessionClaims, DbError> {
        Err(DbError::Database("not used".into()))
    }
    async fn is_user_blocked(&self, _user_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn get_project(&self, _project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        if matches!(self.mode, FailingResolverMode::Project) {
            return Err(DbError::Database("pg outage on Project".into()));
        }
        Ok(None)
    }
    async fn get_current_plan(&self, _project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        if matches!(self.mode, FailingResolverMode::CurrentPlan) {
            return Err(DbError::Database("pg outage on current plan".into()));
        }
        Ok(None)
    }
    async fn check_project_sso(
        &self,
        _user_id: &str,
        _project_id: &str,
        _headers: &axum::http::HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        Ok(SsoCheckStatus::Satisfied)
    }
    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        if matches!(self.mode, FailingResolverMode::GlobalPermissions) {
            return Err(DbError::Database(format!(
                "pg outage global perms {user_id}"
            )));
        }
        Ok(UserGlobalAccessPermission {
            project_ids: Vec::new(),
            global_permissions: vec!["User".to_owned()],
        })
    }
    async fn get_user_tenant_permissions(
        &self,
        _user_id: &str,
        _project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        if matches!(self.mode, FailingResolverMode::TenantPermissions) {
            return Err(DbError::Database("pg outage tenant perms".into()));
        }
        Ok(Some(UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        }))
    }
    async fn get_user_team_ids(
        &self,
        _user_id: &str,
        _project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        if matches!(self.mode, FailingResolverMode::TeamIds) {
            return Err(DbError::Database("pg outage team ids".into()));
        }
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn pg_mcp_backend_propagates_auth_resolver_errors_and_blocks_read_only_master_admin(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, _team_id) = seed_project_and_user(
        &pool,
        "McpAuthErrors",
        &format!("mcp-auth-{}", Uuid::new_v4().simple()),
        &format!("mcp-auth-{}@example.com", Uuid::new_v4().simple()),
    )
    .await?;
    let service = test_pg_service(&pool);
    let catalog = McpCatalog::build_from_schema_ir();
    let list_tool = catalog
        .find_tool("list_monitors")
        .ok_or("missing list_monitors tool")?;
    let create_tool = catalog
        .find_tool("create_label")
        .ok_or("missing create_label tool")?;

    // 1. Read-only master-admin credential must be refused before master-admin branch on mutating tools.
    let backend = PgMcpBackend::new(Arc::clone(&service));
    let ro_master_ctx = ToolExecutionContext {
        project_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_master_admin: true,
        can_write: false,
        permissions: Vec::new(),
        mcp_client_name: Some("ReadOnlyAdmin".to_owned()),
        ..ToolExecutionContext::default()
    };
    let err = backend
        .execute_tool(
            &catalog,
            create_tool,
            &Map::from_iter([(
                "data".to_owned(),
                json!({ "name": "BlockedLabel", "color": "#000000" }),
            )]),
            &ro_master_ctx,
        )
        .await
        .err()
        .ok_or("expected read-only master-admin write to be refused")?;
    assert_eq!(err, "Read-only credentials cannot execute mutating tools.");
    let label_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Label" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(label_count, 0);

    // 2. OAuth user path must propagate every AuthResolver DB error (never swallow with if let Ok).
    let oauth_ctx = ToolExecutionContext {
        project_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_master_admin: false,
        can_write: true,
        permissions: vec![UserPermission::allow("ProjectOwner")],
        ..ToolExecutionContext::default()
    };
    for (mode, expected_substr) in [
        (
            FailingResolverMode::GlobalPermissions,
            "pg outage global perms",
        ),
        (
            FailingResolverMode::TenantPermissions,
            "pg outage tenant perms",
        ),
        (FailingResolverMode::TeamIds, "pg outage team ids"),
        (
            FailingResolverMode::CurrentPlan,
            "pg outage on current plan",
        ),
        (FailingResolverMode::Project, "pg outage on Project"),
    ] {
        let failing = PgMcpBackend::with_auth_resolver(
            Arc::clone(&service),
            Arc::new(FailingAuthResolver { mode }),
        );
        let err = failing
            .execute_tool(&catalog, list_tool, &Map::new(), &oauth_ctx)
            .await
            .err()
            .ok_or_else(|| format!("expected OAuth resolver failure for {expected_substr}"))?;
        assert!(err.contains(expected_substr), "got: {err}");
    }

    // 3. Project API key path must propagate plan/project DB errors (never silently default unpaid=false).
    let api_key_ctx = ToolExecutionContext {
        project_id: Some(project_id.to_string()),
        user_id: None,
        is_master_admin: false,
        can_write: true,
        permissions: vec![UserPermission::allow("ProjectOwner")],
        ..ToolExecutionContext::default()
    };
    for (mode, expected_substr) in [
        (
            FailingResolverMode::CurrentPlan,
            "pg outage on current plan",
        ),
        (FailingResolverMode::Project, "pg outage on Project"),
    ] {
        let failing = PgMcpBackend::with_auth_resolver(
            Arc::clone(&service),
            Arc::new(FailingAuthResolver { mode }),
        );
        let err = failing
            .execute_tool(&catalog, list_tool, &Map::new(), &api_key_ctx)
            .await
            .err()
            .ok_or_else(|| format!("expected API key resolver failure for {expected_substr}"))?;
        assert!(err.contains(expected_substr), "got: {err}");
    }
    Ok(())
}

#[tokio::test]
async fn pg_mcp_backend_builtins_validation_and_oauth_store_error_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, _team_id) = seed_project_and_user(
        &pool,
        "McpBuiltinsProj",
        &format!("mcp-builtins-{}", Uuid::new_v4().simple()),
        &format!("mcp-builtins-{}@example.com", Uuid::new_v4().simple()),
    )
    .await?;
    let service = test_pg_service(&pool);
    let resolver = Arc::new(PgAuthResolver::new(pool.clone(), PgAuthSettings::default()).await?);
    let backend = PgMcpBackend::with_auth_resolver(Arc::clone(&service), resolver.clone());
    assert!(format!("{backend:?}").contains("PgMcpBackend"));
    let live_checker = PgLiveAccessChecker::new(pool.clone(), resolver);
    assert!(format!("{live_checker:?}").contains("PgLiveAccessChecker"));
    let catalog = McpCatalog::build_from_schema_ir();

    // 1. Built-in tools: oneuptime_help, oneuptime_list_resources, oneuptime_describe_resource, oneuptime_whoami (OAuth read-only + fallback)
    let oauth_ro_ctx = ToolExecutionContext {
        project_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_oauth: true,
        can_write: false,
        mcp_client_name: Some("Claude".to_owned()),
        user_email: Some("dev@example.com".to_owned()),
        user_name: Some("Dev".to_owned()),
        permissions: vec![UserPermission::allow("ProjectOwner")],
        ..ToolExecutionContext::default()
    };
    let help_tool = catalog
        .find_tool("oneuptime_help")
        .ok_or("missing oneuptime_help")?;
    let help_out = backend
        .execute_tool(&catalog, help_tool, &Map::new(), &oauth_ro_ctx)
        .await?;
    assert_eq!(help_out["server"], "OneUptime MCP Server");

    let list_res_tool = catalog
        .find_tool("oneuptime_list_resources")
        .ok_or("missing oneuptime_list_resources")?;
    let list_res_out = backend
        .execute_tool(&catalog, list_res_tool, &Map::new(), &oauth_ro_ctx)
        .await?;
    assert!(list_res_out.is_object());

    let desc_tool = catalog
        .find_tool("oneuptime_describe_resource")
        .ok_or("missing oneuptime_describe_resource")?;
    let desc_out = backend
        .execute_tool(
            &catalog,
            desc_tool,
            &Map::from_iter([("resource".to_owned(), json!("monitor"))]),
            &oauth_ro_ctx,
        )
        .await?;
    assert!(desc_out.is_object());

    let whoami_tool = catalog
        .find_tool("oneuptime_whoami")
        .ok_or("missing oneuptime_whoami")?;
    let whoami_out = backend
        .execute_tool(&catalog, whoami_tool, &Map::new(), &oauth_ro_ctx)
        .await?;
    assert_eq!(whoami_out["authentication"], "oauth");
    assert_eq!(whoami_out["access"], "read-only");

    // Empty projects fallback when project_id doesn't exist in DB
    let fallback_ctx = ToolExecutionContext {
        project_id: Some(Uuid::new_v4().to_string()),
        user_id: Some(user_id.to_string()),
        is_oauth: true,
        can_write: true,
        ..ToolExecutionContext::default()
    };
    let whoami_fb = backend
        .execute_tool(&catalog, whoami_tool, &Map::new(), &fallback_ctx)
        .await?;
    assert_eq!(whoami_fb["access"], "read-and-write");
    assert_eq!(whoami_fb["projects"].as_array().map(Vec::len), Some(1));

    // 2. Missing project_id on non-public tool + OAuth path without auth_resolver + master_admin read path + explicit select columns
    let no_resolver_backend = PgMcpBackend::new(Arc::clone(&service));
    let list_monitors = catalog
        .find_tool("list_monitors")
        .ok_or("missing list_monitors")?;
    let missing_proj_err = no_resolver_backend
        .execute_tool(
            &catalog,
            list_monitors,
            &Map::new(),
            &ToolExecutionContext::default(),
        )
        .await
        .err()
        .ok_or("expected missing project_id error")?;
    assert!(missing_proj_err.contains("Project context is required"));

    // OAuth without resolver uses ctx.permissions directly + explicit select columns
    let explicit_sel = Map::from_iter([(
        "select".to_owned(),
        json!({ "_id": true, "name": true, "slug": false }),
    )]);
    let listed = no_resolver_backend
        .execute_tool(&catalog, list_monitors, &explicit_sel, &oauth_ro_ctx)
        .await?;
    assert_eq!(listed["success"], true);

    // Master admin with resolver
    let master_ctx = ToolExecutionContext {
        project_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_master_admin: true,
        can_write: true,
        ..ToolExecutionContext::default()
    };
    let listed_master = backend
        .execute_tool(&catalog, list_monitors, &Map::new(), &master_ctx)
        .await?;
    assert_eq!(listed_master["success"], true);

    // 3. CRUD validation errors: missing data/id, invalid UUID, NotFound on read/update/delete
    let create_label = catalog
        .find_tool("create_label")
        .ok_or("missing create_label")?;
    let get_label = catalog.find_tool("get_label").ok_or("missing get_label")?;
    let update_label = catalog
        .find_tool("update_label")
        .ok_or("missing update_label")?;
    let delete_label = catalog
        .find_tool("delete_label")
        .ok_or("missing delete_label")?;

    assert!(backend
        .execute_tool(&catalog, create_label, &Map::new(), &master_ctx)
        .await
        .is_err());
    assert!(backend
        .execute_tool(&catalog, get_label, &Map::new(), &master_ctx)
        .await
        .is_err());
    assert!(backend
        .execute_tool(
            &catalog,
            get_label,
            &Map::from_iter([("id".to_owned(), json!("not-a-uuid"))]),
            &master_ctx,
        )
        .await
        .is_err());
    assert!(backend
        .execute_tool(
            &catalog,
            get_label,
            &Map::from_iter([("id".to_owned(), json!(Uuid::new_v4().to_string()))]),
            &master_ctx,
        )
        .await
        .is_err());
    assert!(backend
        .execute_tool(&catalog, update_label, &Map::new(), &master_ctx)
        .await
        .is_err());
    assert!(backend
        .execute_tool(
            &catalog,
            update_label,
            &Map::from_iter([("id".to_owned(), json!("bad-uuid"))]),
            &master_ctx,
        )
        .await
        .is_err());
    assert!(backend
        .execute_tool(
            &catalog,
            update_label,
            &Map::from_iter([("id".to_owned(), json!(Uuid::new_v4().to_string()))]),
            &master_ctx,
        )
        .await
        .is_err());
    assert!(backend
        .execute_tool(
            &catalog,
            update_label,
            &Map::from_iter([
                ("id".to_owned(), json!(Uuid::new_v4().to_string())),
                ("data".to_owned(), json!({ "name": "Nope" })),
            ]),
            &master_ctx,
        )
        .await
        .is_err());
    assert!(backend
        .execute_tool(&catalog, delete_label, &Map::new(), &master_ctx)
        .await
        .is_err());
    assert!(backend
        .execute_tool(
            &catalog,
            delete_label,
            &Map::from_iter([("id".to_owned(), json!("bad-uuid"))]),
            &master_ctx,
        )
        .await
        .is_err());
    assert!(backend
        .execute_tool(
            &catalog,
            delete_label,
            &Map::from_iter([("id".to_owned(), json!(Uuid::new_v4().to_string()))]),
            &master_ctx,
        )
        .await
        .is_err());

    // 4. PgMcpOAuthStore::pool() + invalid UUID branches + delete_expired_token + PgProjectDirectory empty
    let oauth_store = PgMcpOAuthStore::new(pool.clone());
    assert!(!oauth_store.pool().is_closed());
    let bad_client = RegisteredOAuthClient {
        client_id: "not-a-uuid".to_owned(),
        client_name: "Bad".to_owned(),
        client_uri: Some("https://client.example".to_owned()),
        redirect_uris: vec!["https://client.example/cb".to_owned()],
        token_endpoint_auth_method: ClientAuthMethod::None,
        client_secret_hash: None,
        is_cimd: false,
    };
    assert!(oauth_store
        .insert_client(&bad_client, Utc::now())
        .await
        .is_err());
    let dummy_tok = StoredOAuthToken {
        token_type: McpOAuthTokenType::AuthorizationCode,
        grant_id: "not-a-uuid".to_owned(),
        redirect_uri: None,
        code_challenge: None,
        expires_at: Utc::now() - ChronoDuration::minutes(5),
        consumed_at: None,
        revoked: false,
    };
    for (gid, pid, uid) in [
        (
            "bad".to_owned(),
            project_id.to_string(),
            user_id.to_string(),
        ),
        (
            Uuid::new_v4().to_string(),
            "bad".to_owned(),
            user_id.to_string(),
        ),
        (
            Uuid::new_v4().to_string(),
            project_id.to_string(),
            "bad".to_owned(),
        ),
    ] {
        let g = OAuthGrantRecord {
            grant_id: gid,
            client_id: "c1".to_owned(),
            client_name: "C1".to_owned(),
            user_id: uid,
            project_id: pid,
            scopes: vec![McpOAuthScope::Read],
            resource: "https://oneuptime.example/mcp".to_owned(),
            revoked: false,
            sso: None,
        };
        assert!(oauth_store
            .create_grant_with_code(&g, "hash-x", &dummy_tok, Utc::now())
            .await
            .is_err());
    }
    oauth_store.delete_expired_token("missing-hash").await?;

    let dir = PgProjectDirectory::new(pool.clone());
    assert!(dir
        .project_names(&["not-a-uuid".to_owned()])
        .await?
        .is_empty());
    Ok(())
}

/// Live PostgreSQL regression test for `#16358` (`R2-T5-01`): when billing is enabled, MCP OAuth
/// consent must fail closed (`ProjectRefusal::Plan` on `details` and `402 Payment Required` on
/// `approve`, creating zero `McpOAuthGrant` rows) whenever a project has a NULL or unrecognized
/// `paymentProviderPlanId` (with or without unpaid status), a Free plan, or an unpaid Growth plan.
/// Valid paid Growth plans and billing-disabled deployments must succeed.
#[tokio::test]
async fn pg_consent_fails_closed_on_missing_or_invalid_plan_when_billing_enabled() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let user_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    let email = format!("plan-gate-{}@test.local", user_id.simple());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, email, name, slug, "isBlocked")
           VALUES ($1, 1, $2, 'Plan Tester', $2, false)"#,
    )
    .bind(user_id)
    .bind(&email)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", version, "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
           VALUES ($1, 1, $2, $1::text, now() + interval '1 day', false)"#,
    )
    .bind(session_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let seed_project = |name: &'static str,
                        plan_id: Option<&'static str>,
                        sub_status: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            let pid = Uuid::new_v4();
            let team_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" (
                       "_id", version, name, slug, "isBlocked", "requireSsoForLogin",
                       "paymentProviderPlanId", "paymentProviderSubscriptionStatus"
                   ) VALUES ($1, 1, $2, $3, false, false, $4, $5)"#,
            )
            .bind(pid)
            .bind(name)
            .bind(format!("plan-{}", pid.simple()))
            .bind(plan_id)
            .bind(sub_status)
            .execute(&pool)
            .await?;
            sqlx::query(r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', $3)"#)
                .bind(team_id)
                .bind(pid)
                .bind(format!("owners-{}", team_id.simple()))
                .execute(&pool)
                .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES ($1, 1, $2, $3, $4, true)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(team_id)
            .bind(user_id)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamPermission" ("_id", version, "projectId", "teamId", permission, "isBlockPermission")
                   VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(team_id)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(pid)
        }
    };

    let null_plan_pid = seed_project("Null Plan", None, Some("active")).await?;
    let invalid_plan_paid_pid = seed_project(
        "Invalid Plan Paid",
        Some("price_unknown_legacy"),
        Some("active"),
    )
    .await?;
    let invalid_plan_unpaid_pid = seed_project(
        "Invalid Plan Unpaid",
        Some("price_unknown_legacy"),
        Some("unpaid"),
    )
    .await?;
    let free_plan_pid = seed_project("Free Plan", Some("price_free_m"), Some("active")).await?;
    let unpaid_growth_pid =
        seed_project("Unpaid Growth", Some("price_growth_m"), Some("unpaid")).await?;
    let paid_growth_pid =
        seed_project("Paid Growth", Some("price_growth_m"), Some("active")).await?;

    let signing_key = "pg-consent-plan-gate-signing-key";
    let session_jwt = sign_session_token(
        signing_key,
        &SessionTokenFields {
            user_id: user_id.to_string(),
            email: email.clone(),
            name: "Plan Tester".to_owned(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session_id.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        Utc::now().timestamp() - 1,
        3600,
    );

    let build_app = |billing_enabled: bool| {
        let settings = PgAuthSettings {
            billing_enabled,
            subscription_plans: vec![
                SubscriptionPlan {
                    name: "Free".to_owned(),
                    monthly_plan_id: "price_free_m".to_owned(),
                    yearly_plan_id: "price_free_y".to_owned(),
                },
                SubscriptionPlan {
                    name: "Growth".to_owned(),
                    monthly_plan_id: "price_growth_m".to_owned(),
                    yearly_plan_id: "price_growth_y".to_owned(),
                },
            ],
            mcp_oauth_enabled: true,
            ..PgAuthSettings::default()
        };
        let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            signing_key.to_owned(),
        ));
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
        let oauth = Arc::new(McpOAuthServer::with_store(
            McpOAuthConfig::new("https", "oneuptime.test", signing_key),
            Arc::new(CimdResolver::new()),
            Arc::new(PgLiveAccessChecker::new(
                pool.clone(),
                Arc::clone(&resolver),
            )),
            Arc::new(McpRateLimiter::new(cache)),
            Arc::new(PgMcpOAuthStore::new(pool.clone())),
        ));
        let state = Arc::new(
            McpState::with_components(
                Arc::new(McpCatalog::build_from_schema_ir()),
                oauth,
                WritePolicy::default(),
                Arc::new(PgMcpBackend::with_auth_resolver(
                    test_pg_service(&pool),
                    Arc::clone(&resolver),
                )),
                Arc::new(PgApiKeyVerifier::new(Arc::clone(&resolver))),
            )
            .with_consent_auth(resolver)
            .with_project_directory(Arc::new(PgProjectDirectory::new(pool.clone()))),
        );
        (Arc::clone(&state), build_router(state))
    };

    let (billing_state, billing_app) = build_app(true);
    let registered = billing_state
        .oauth
        .register_client(
            ClientMetadata::parse_registration_request(&json!({
                "client_name": "Plan Gate Client",
                "redirect_uris": ["http://127.0.0.1:9191/cb"],
                "token_endpoint_auth_method": "none",
            }))?,
            Utc::now(),
        )
        .await?;
    let ticket = McpOAuthAuthorizationRequest {
        client_id: registered.client_id.clone(),
        client_kind: McpOAuthClientKind::Registered,
        client_name: "Plan Gate Client".to_owned(),
        client_uri: None,
        redirect_uri: "http://127.0.0.1:9191/cb".to_owned(),
        code_challenge: Pkce::compute_challenge(&"p".repeat(64)),
        state: Some("s1".to_owned()),
        scopes: vec![McpOAuthScope::Read],
        resource: billing_state.oauth.config.resource(),
    }
    .to_ticket(signing_key, Utc::now())
    .ok_or("ticket")?;

    // 1. Details lists NULL/invalid/Free/unpaid-Growth projects with refusal="plan",
    //    and only Paid Growth as eligible.
    let details_resp = billing_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp/oauth/consent/details")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, "https://oneuptime.test")
                .header("sec-fetch-site", "same-origin")
                .header(header::COOKIE, format!("user-token={session_jwt}"))
                .body(Body::from(json!({ "request": ticket }).to_string()))?,
        )
        .await?;
    assert_eq!(details_resp.status(), StatusCode::OK);
    let details_body: Value =
        serde_json::from_slice(&details_resp.into_body().collect().await?.to_bytes())?;
    let projects = details_body["projects"]
        .as_array()
        .ok_or("projects array")?;
    let find_project = |pid: Uuid| -> Option<&Value> {
        projects
            .iter()
            .find(|entry| entry["id"].as_str() == Some(&pid.to_string()))
    };
    for refused_pid in [
        null_plan_pid,
        invalid_plan_paid_pid,
        invalid_plan_unpaid_pid,
        free_plan_pid,
        unpaid_growth_pid,
    ] {
        let entry = find_project(refused_pid).ok_or("project in details")?;
        assert_eq!(entry["isEligible"], json!(false), "pid={refused_pid}");
        assert_eq!(entry["refusal"], json!("plan"), "pid={refused_pid}");
    }
    let paid_entry = find_project(paid_growth_pid).ok_or("paid growth project")?;
    assert_eq!(paid_entry["isEligible"], json!(true));
    assert_eq!(paid_entry["refusal"], Value::Null);

    // 2. Approve refuses every ineligible project with 402 and creates ZERO grants.
    for refused_pid in [
        null_plan_pid,
        invalid_plan_paid_pid,
        invalid_plan_unpaid_pid,
        free_plan_pid,
        unpaid_growth_pid,
    ] {
        let approve_resp = billing_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp/oauth/consent/approve")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ORIGIN, "https://oneuptime.test")
                    .header("sec-fetch-site", "same-origin")
                    .header(header::COOKIE, format!("user-token={session_jwt}"))
                    .body(Body::from(
                        json!({
                            "request": ticket,
                            "projectId": refused_pid.to_string(),
                            "access": "read"
                        })
                        .to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(
            approve_resp.status(),
            StatusCode::PAYMENT_REQUIRED,
            "expected 402 for ineligible project {refused_pid}"
        );
    }
    let grant_count_before: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "McpOAuthGrant""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(grant_count_before, 0);

    // 3. Approve succeeds for Paid Growth and creates the grant.
    let approve_paid = billing_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp/oauth/consent/approve")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, "https://oneuptime.test")
                .header("sec-fetch-site", "same-origin")
                .header(header::COOKIE, format!("user-token={session_jwt}"))
                .body(Body::from(
                    json!({
                        "request": ticket,
                        "projectId": paid_growth_pid.to_string(),
                        "access": "read"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(approve_paid.status(), StatusCode::OK);
    let grant_count_after: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "McpOAuthGrant""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(grant_count_after, 1);

    // 4. When billing is disabled, NULL plan passes both details and approve.
    let (_no_billing_state, no_billing_app) = build_app(false);
    let approve_no_billing = no_billing_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp/oauth/consent/approve")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, "https://oneuptime.test")
                .header("sec-fetch-site", "same-origin")
                .header(header::COOKIE, format!("user-token={session_jwt}"))
                .body(Body::from(
                    json!({
                        "request": ticket,
                        "projectId": null_plan_pid.to_string(),
                        "access": "read"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(approve_no_billing.status(), StatusCode::OK);
    Ok(())
}
