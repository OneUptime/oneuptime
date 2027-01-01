//! Live PostgreSQL integration tests for `ou-mcp`:
//! - `PgMcpBackend`: the record tools over the API's routes, held to their caller's project and
//!   permissions, read-only enforcement, and AlwaysAskWrites protection
//! - `PgApiKeyVerifier`: Master API key + Project API key verification via `PgAuthResolver`
//! - `PgLiveAccessChecker`: active member, blocked user, blocked project, `AuthorizeMcpClient`
//!   team block, and SSO freshness
//! - `PgProjectDirectory`: live project name lookup from `"Project"`
//! - `PgMcpOAuthStore`: full OAuth 2.1 lifecycle over `"McpOAuthClient"`, `"McpOAuthGrant"`,
//!   and `"McpOAuthToken"` (DCR, PKCE auth code single-use & replay revocation, refresh token
//!   rotation + grace period + post-grace replay revocation, revocation endpoint, access token
//!   verification) + full HTTP router end-to-end without unbounded PostgreSQL audit rows

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    AuthResolver, BaseApiConfig, BaseApiRouter, McpDelegationClaims, PgAuthResolver,
    PgAuthSettings, ProjectAuthState, ProjectPlan, ResolvedApiKey, SsoCheckStatus,
    SubscriptionPlan, UserSessionClaims,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgService,
    PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_jobs::PgJobQueue;
use ou_mcp::{
    build_router, ApiKeyVerifier, AuthorizeParams, CimdResolver, ClientAuthMethod, ClientMetadata,
    LiveAccessChecker, McpApiClient, McpApiResponse, McpAuditEntry, McpCatalog,
    McpOAuthAuthorizationRequest, McpOAuthClientKind, McpOAuthConfig, McpOAuthScope,
    McpOAuthServer, McpOAuthStore, McpOAuthTokenType, McpRateLimiter, McpState, McpToolBackend,
    OAuthGrantRecord, ParamValue, PgApiKeyVerifier, PgLiveAccessChecker, PgMcpBackend,
    PgMcpOAuthStore, PgProjectDirectory, Pkce, ProjectDirectory, RegisteredOAuthClient,
    RevocationParams, RouterApiClient, StoredOAuthToken, TokenEndpointParams, ToolExecutionContext,
    WritePolicy, HEADER_X_API_KEY, REFRESH_REUSE_GRACE_SECS,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn test_service_config() -> PgServiceConfig {
    PgServiceConfig {
        encryption_secret: "mcp-test-encryption-secret".to_owned(),
        ..PgServiceConfig::default()
    }
}

fn service_on(pool: &PgPool, config: PgServiceConfig) -> Arc<PgService> {
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    Arc::new(PgService::new(executor, config))
}

fn test_pg_service(pool: &PgPool) -> Arc<PgService> {
    service_on(pool, test_service_config())
}

/// An MCP server's backend on `pool`, for callers `auth` knows: its tools, and the API whose
/// routes they read and write records over, use `config`.
pub(crate) fn backend_on(
    pool: &PgPool,
    config: PgServiceConfig,
    auth: &Arc<dyn AuthResolver>,
) -> PgMcpBackend {
    let routes = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::clone(auth),
        service_config: config.clone(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_owned(),
    });
    PgMcpBackend::with_auth_resolver(service_on(pool, config), Arc::clone(auth))
        .with_api_client(Arc::new(RouterApiClient::over(routes)))
}

pub(crate) async fn seed_project_and_user(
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

/// The record tools create, read, change and delete as their caller, in its own project alone,
/// and a connection its user made read-only changes nothing.
#[tokio::test]
async fn pg_record_tools_work_as_their_caller_in_its_own_project() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let scene = SsoProject::seed(pool.clone()).await?;
    let (other, _, _) = seed_project_and_user(&pool, "Beta", "beta", "bob@beta.test").await?;
    let owner = [("ProjectOwner", None, false)];
    let alpha = seed_api_key(&pool, scene.project, &owner).await?;
    let beta = seed_api_key(&pool, other, &owner).await?;
    let client = scene.client().await?;
    let connected = scene.connect(&client, &scene.sso_cookie()?).await?;
    let reader = format!("Bearer {}", connected.map_err(|body| body.to_string())?);
    let (_, app) = scene.server();
    let as_reader = |tool: &'static str, arguments: Value| {
        let (app, reader) = (app.clone(), reader.clone());
        async move { call_tool_as(&app, ("authorization", &reader), tool, arguments).await }
    };
    let labels = || sqlx::query_scalar::<_, String>(r#"SELECT name FROM "Label" ORDER BY name"#);

    // The client may read; a change is refused before any tool runs.
    let payments = json!({ "name": "Payments", "color": "#ff0000" });
    let refused = post_tool_call(
        &app,
        ("authorization", &reader),
        "create_label",
        payments.clone(),
    )
    .await?;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    // Its fields beside each other, or in `data`, as earlier releases described them.
    let created = call_tool(&app, &alpha, "create_label", payments).await?;
    let created = &created["structuredContent"];
    assert_eq!(created["success"], true, "{created}");
    assert_eq!(created["message"], "Successfully created Label");
    assert_eq!(created["data"]["name"], "Payments");
    let id = created["data"]["_id"].as_str().ok_or("no _id")?.to_owned();
    let in_data = json!({ "data": { "name": "Checkout", "color": "#2563eb" } });
    let second = call_tool(&app, &alpha, "create_label", in_data).await?;
    let second = second["structuredContent"]["data"]["_id"].clone();
    assert_eq!(labels().fetch_all(&pool).await?, ["Checkout", "Payments"]);

    // An agent is answered nothing of what it made that nobody may read.
    let reports = json!({
        "name": "Reports",
        "tool": "Metabase",
        "credentials": "{\"apiKey\":\"not-read-again\"}",
    });
    let made = call_tool(&app, &alpha, "create_bi_tool", reports).await?;
    let made = &made["structuredContent"]["data"];
    assert_eq!(made["name"], "Reports", "{made}");
    assert_eq!(made.get("credentials"), None);

    // Read by the key and by the client alike.
    for read in [
        call_tool(&app, &alpha, "get_label", json!({ "id": id })).await?,
        as_reader("get_label", json!({ "id": id })).await?,
    ] {
        let read = &read["structuredContent"];
        assert_eq!(read["resourceId"], json!(id), "{read}");
        assert_eq!(read["data"]["name"], "Payments");
    }
    let by_name = json!({ "query": { "name": "Checkout" } });
    let listed = as_reader("list_labels", by_name.clone()).await?;
    let listed = &listed["structuredContent"];
    assert_eq!(listed["message"], "Returning 1 of 1 matching Label");
    assert_eq!(listed["data"][0]["_id"], second);
    let counted = call_tool(&app, &alpha, "count_labels", by_name).await?;
    assert_eq!(
        counted["structuredContent"],
        json!({
            "success": true,
            "operation": "count",
            "resourceType": "Labels",
            "count": 1,
            "message": "Total count of Labels: 1"
        })
    );

    // Another project's key sees and changes none of them.
    let counted = call_tool(&app, &beta, "count_labels", json!({})).await?;
    assert_eq!(counted["structuredContent"]["count"], 0, "{counted}");
    let unseen = call_tool(&app, &beta, "get_label", json!({ "id": id })).await?;
    assert_eq!(unseen["structuredContent"]["statusCode"], 404, "{unseen}");
    let rename = json!({ "id": id, "name": "Payments-US" });
    let refused = call_tool(&app, &beta, "update_label", rename.clone()).await?;
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(labels().fetch_all(&pool).await?, ["Checkout", "Payments"]);

    let updated = call_tool(&app, &alpha, "update_label", rename).await?;
    assert_eq!(
        updated["structuredContent"],
        json!({
            "success": true,
            "operation": "update",
            "resourceType": "Label",
            "resourceId": id,
            "message": format!("Successfully updated Label (ID: {id})."),
            "note": "Use get_label with this id to see the updated record."
        })
    );
    let deleted = call_tool(&app, &alpha, "delete_label", json!({ "id": second })).await?;
    let deleted = &deleted["structuredContent"];
    assert_eq!(deleted["success"], true, "{deleted}");
    assert_eq!(deleted["resourceId"], second);
    let kept = r#"SELECT name FROM "Label" WHERE "deletedAt" IS NULL"#;
    let kept: Vec<String> = sqlx::query_scalar(kept).fetch_all(&pool).await?;
    assert_eq!(kept, ["Payments-US"]);
    Ok(())
}

/// A caller is told which project its credential is for, as whom it signed in and whether it may
/// make changes; one that may not read the project is told its ID all the same.
#[tokio::test]
async fn pg_a_caller_is_told_which_project_its_credential_is_for() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let scene = SsoProject::seed(pool.clone()).await?;
    let client = scene.client().await?;
    let cookie = scene.sso_cookie()?;
    let (_, app) = scene.server();
    let project = |name: Option<&str>| json!([{ "projectId": scene.project, "projectName": name }]);
    let acts_as = "You are signed in with OAuth and act as this OneUptime user in the project above, with that user's permissions. projectId is inferred automatically on create operations.";
    for (scope, access, note) in [
        (McpOAuthScope::Write, "read-and-write", ""),
        (McpOAuthScope::Read, "read-only", " This connection is read-only: tools that create, update, delete, acknowledge or resolve will be refused until the user authorizes read and write access."),
    ] {
        let connected = scene.connect_to(&client, &cookie, scope).await?;
        let bearer = format!("Bearer {}", connected.map_err(|body| body.to_string())?);
        let bearer = ("authorization", bearer.as_str());
        let told = call_tool_as(&app, bearer, "oneuptime_whoami", json!({})).await?;
        assert_eq!(
            told["structuredContent"],
            json!({
                "success": true,
                "operation": "oneuptime_whoami",
                "projects": project(Some("Signs On")),
                "authentication": "oauth",
                "signedInAs": { "email": "dev@sso.test", "name": "Alice Eng" },
                "client": "Claude Desktop",
                "access": access,
                "message": format!("{acts_as}{note}"),
            })
        );
    }
    // Every key reads what its project is called, unless reading the project is blocked for it.
    let owner = ("ProjectOwner", None, false);
    let limited = ("ReadProjectIncident", None, false);
    let blocked = ("ReadProject", None, true);
    for (grants, name) in [
        (vec![owner], Some("Signs On")),
        (vec![limited], Some("Signs On")),
        (vec![owner, blocked], None),
    ] {
        let key = seed_api_key(&pool, scene.project, &grants).await?;
        let told = call_tool(&app, &key, "oneuptime_whoami", json!({})).await?;
        assert_eq!(
            told["structuredContent"],
            json!({
                "success": true,
                "operation": "oneuptime_whoami",
                "projects": project(name),
                "message": "These are the project(s) your API key can access. projectId is inferred automatically on create operations.",
            }),
            "{grants:?}"
        );
    }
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

    // 3. Exchange authorization code for access + refresh tokens (and verify lastUsedAt renewed)
    let client_uuid = Uuid::parse_str(&reg.client_id)?;
    let aged_used_at = t0 - ChronoDuration::days(45);
    sqlx::query(r#"UPDATE "McpOAuthClient" SET "lastUsedAt" = $2 WHERE _id = $1"#)
        .bind(client_uuid)
        .bind(aged_used_at)
        .execute(&pool)
        .await?;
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
    let auth_used_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lastUsedAt" FROM "McpOAuthClient" WHERE _id = $1"#)
            .bind(client_uuid)
            .fetch_one(&pool)
            .await?;
    assert!(
        auth_used_at.is_some_and(|at| at >= t0 - ChronoDuration::seconds(1)),
        "expected McpOAuthClient.lastUsedAt to be set on authorization_code exchange, got {auth_used_at:?}"
    );

    // 4. Authenticate access token against live PG
    let principal = oauth
        .authenticate_access_token(&tok1.access_token, t0 + ChronoDuration::seconds(5))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(principal.user_id, user_id.to_string());
    assert_eq!(principal.project_id, project_id.to_string());
    assert!(principal.can_write);

    // 5. Refresh token rotation + reuse inside 60s grace window succeeds, and renews
    //    McpOAuthClient.lastUsedAt when older than a day (at most once per day).
    let stale_used_at = t0 - ChronoDuration::days(80);
    sqlx::query(r#"UPDATE "McpOAuthClient" SET "lastUsedAt" = $2 WHERE _id = $1"#)
        .bind(client_uuid)
        .bind(stale_used_at)
        .execute(&pool)
        .await?;
    let refresh_t1 = t0 + ChronoDuration::seconds(10);
    let tok2 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "refresh_token".to_owned(),
                refresh_token: Some(tok1.refresh_token.clone()),
                ..TokenEndpointParams::default()
            },
            Some(&basic),
            refresh_t1,
        )
        .await?;
    assert_ne!(tok2.refresh_token, tok1.refresh_token);
    let renewed_used_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lastUsedAt" FROM "McpOAuthClient" WHERE _id = $1"#)
            .bind(client_uuid)
            .fetch_one(&pool)
            .await?;
    assert!(
        renewed_used_at.is_some_and(|at| at >= refresh_t1 - ChronoDuration::seconds(1)),
        "expected McpOAuthClient.lastUsedAt to be renewed after refresh, got {renewed_used_at:?}"
    );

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
    // Within 24h, lastUsedAt is not rewritten on every refresh.
    let kept_used_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lastUsedAt" FROM "McpOAuthClient" WHERE _id = $1"#)
            .bind(client_uuid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept_used_at, renewed_used_at);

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

    // 7. End-to-end HTTP POST /mcp with PgMcpBackend + PgApiKeyVerifier (no PG audit rows)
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
            Arc::new(backend_on(&pool, test_service_config(), &resolver)),
            Arc::new(PgApiKeyVerifier::new(Arc::clone(&resolver))),
        )
        .with_consent_auth(Arc::clone(&resolver))
        .with_project_directory(Arc::new(PgProjectDirectory::new(pool.clone()))),
    );
    let app = build_router(Arc::clone(&state));

    // Unauthenticated batch calls to helper tools must not create or write to ou_mcp_audit_log.
    let unauth_batch = json!([
        {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "oneuptime_help", "arguments": {}}},
        {"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "oneuptime_help", "arguments": {}}},
        {"jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": {"name": "oneuptime_help", "arguments": {}}}
    ]);
    let unauth_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .body(Body::from(unauth_batch.to_string()))?,
        )
        .await?;
    assert_eq!(unauth_resp.status(), StatusCode::OK);
    let audit_table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ou_mcp_audit_log') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        !audit_table_exists,
        "ou_mcp_audit_log table must not be created or written by MCP calls"
    );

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

    // Verify bounded in-memory audit log recorded the call and PG has no ou_mcp_audit_log table.
    let entries: Vec<McpAuditEntry> = state.audit_entries();
    assert!(
        entries.iter().any(|e| e.tool_name == "count_labels"
            && e.project_id.as_deref() == Some(&project_id.to_string())
            && e.success),
        "{entries:?}"
    );
    let audit_table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ou_mcp_audit_log') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(!audit_table_exists);

    // Upgrading from an earlier build that created ou_mcp_audit_log drops the table idempotently.
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS public."ou_mcp_audit_log" ("_id" UUID PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    let drop_sql = include_str!("../../../ou-db-pg/migrations/1809358780000-DropMcpAuditLog.sql");
    sqlx::raw_sql(drop_sql).execute(&pool).await?;
    sqlx::raw_sql(drop_sql).execute(&pool).await?;
    let exists_after_drop: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ou_mcp_audit_log') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(!exists_after_drop);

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
    let entries: Vec<McpAuditEntry> = state.audit_entries();
    assert!(
        entries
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

/// An incident's create takes its owners beside its fields and hands them to the create as its
/// misc data, where the incident's hooks add them; they are not written as columns.
#[tokio::test]
async fn pg_the_owners_of_a_new_incident_are_handed_to_its_create() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, user, team) =
        seed_project_and_user(&pool, "Gamma", "gamma", "carol@gamma.test").await?;
    let key = seed_api_key(&pool, project, &[("ProjectOwner", None, false)]).await?;
    let created_state = Some("isCreatedState");
    let state = seed_list_row(
        &pool,
        "IncidentState",
        project,
        "Identified",
        1,
        created_state,
    )
    .await?;
    let severity = seed_list_row(&pool, "IncidentSeverity", project, "Critical", 1, None).await?;

    let picked = Arc::new(RecordsOwnersPicked::default());
    *picked.initial_state.lock() = Some(state);
    let mut hooks = PgHookRegistry::new();
    hooks.register("Incident", Arc::clone(&picked) as Arc<dyn ModelHooks>)?;
    let config = PgServiceConfig {
        hooks,
        ..test_service_config()
    };
    let app = mcp_server_with(config, &pool);
    let owners = json!({ "ownerUsers": [user], "ownerTeams": [team] });
    let mut incident = json!({ "title": "Checkout is down", "incidentSeverityId": severity });
    for list in ["ownerUsers", "ownerTeams"] {
        incident[list] = owners[list].clone();
    }
    let declared = call_tool(&app, &key, "create_incident", incident).await?;
    assert_ne!(declared["isError"], true, "{declared}");
    let titles = || sqlx::query_scalar::<_, String>(r#"SELECT title FROM "Incident""#);
    assert_eq!(titles().fetch_all(&pool).await?, ["Checkout is down"]);
    let misc = picked.misc.lock().last().cloned();
    assert_eq!(misc.map(Value::Object), Some(owners));

    // An owner that is not an ID is refused before anything is written.
    let second = json!({
        "data": { "title": "Second", "incidentSeverityId": severity },
        "ownerUsers": ["alice@gamma.test"],
    });
    let refused = call_tool(&app, &key, "create_incident", second).await?;
    let error = refused["structuredContent"]["error"].as_str();
    let error = error.ok_or_else(|| format!("taken: {refused}"))?;
    assert!(
        error.contains("Invalid ownerUsers entry 'alice@gamma.test'"),
        "{error}"
    );
    assert_eq!(titles().fetch_all(&pool).await?.len(), 1);
    Ok(())
}

/// A state, severity or other row of an ordered list, seeded for the workflow tools.
pub(crate) async fn seed_list_row(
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
    let has_slug = table.ends_with("Severity")
        || matches!(table, "IncidentState" | "ScheduledMaintenanceState");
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
            Ok::<_, Box<dyn std::error::Error>>(backend.execute_tool(tool, &arguments, &ctx).await)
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
    assert!(backend.execute_tool(tool, &args, &read_only).await.is_err());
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
            Ok::<_, Box<dyn std::error::Error>>(backend.execute_tool(tool, &arguments, &ctx).await)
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
pub(crate) type KeyGrant<'a> = (&'a str, Option<&'a str>, bool);

/// An API key of `project` that holds `grants`: what it is sent as.
pub(crate) async fn seed_api_key(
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
    mcp_server_with(test_service_config(), pool)
}

/// The MCP server on `pool`, whose tools and their API use `config`.
pub(crate) fn mcp_server_with(config: PgServiceConfig, pool: &PgPool) -> axum::Router {
    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-test-signing-key".to_owned(),
    ));
    let backend = backend_on(pool, config, &resolver)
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
pub(crate) async fn call_tool(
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
    let answer = post_tool_call(app, credential, tool, arguments).await?;
    assert_eq!(answer.status(), StatusCode::OK);
    let answer: Value = serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
    Ok(answer["result"].clone())
}

/// The whole answer of `POST /mcp` to that call.
async fn post_tool_call(
    app: &axum::Router,
    credential: (&str, &str),
    tool: &str,
    arguments: Value,
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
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
    Ok(app.clone().oneshot(request).await?)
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
        let settings = PgAuthSettings {
            mcp_oauth_enabled: true,
            ..PgAuthSettings::default()
        };
        let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
            self.pool.clone(),
            settings,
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
                Arc::new(backend_on(&self.pool, test_service_config(), &resolver)),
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

/// The webhook key of a workflow runs it. A client its user connected with read and write access is
/// told the key when it names it; one that may only read is refused it, and told why, and reads
/// the rest.
#[tokio::test]
async fn pg_a_client_that_may_only_read_is_not_given_the_key_of_a_workflow() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let scene = SsoProject::seed(pool.clone()).await?;
    let workflow = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" (_id, version, "projectId", name, slug, "webhookSecretKey")
           VALUES ($1, 1, $2, 'Tell the shop', $1::text, 'key-of-the-shop')"#,
    )
    .bind(workflow)
    .bind(scene.project)
    .execute(&pool)
    .await?;
    let signed_on = scene.sso_cookie()?;
    let (_, app) = scene.server();
    let mut answers = Vec::new();
    for access in [McpOAuthScope::Write, McpOAuthScope::Read] {
        let client = scene.client().await?;
        let token = scene.connect_to(&client, &signed_on, access).await?;
        let bearer = format!("Bearer {}", token.map_err(|body| body.to_string())?);
        let credential = (header::AUTHORIZATION.as_str(), bearer.as_str());
        let named = json!({ "id": workflow, "select": ["name", "webhookSecretKey"] });
        let unnamed = json!({ "id": workflow });
        for (tool, arguments) in [
            ("get_workflow", named.clone()),
            ("list_workflows", named),
            ("get_workflow", unnamed.clone()),
            ("list_workflows", unnamed),
        ] {
            let answer = call_tool_as(&app, credential, tool, arguments).await?;
            let text = answer.to_string();
            answers.push((
                text.contains("Tell the shop"),
                text.contains("key-of-the-shop"),
                text.contains("A credential that may only read does not get"),
            ));
        }
    }
    let (told, without, refused) = (
        (true, true, false),
        (true, false, false),
        (false, false, true),
    );
    let writing = [told, told, without, without];
    let reading = [refused, refused, without, without];
    assert_eq!(answers, [writing, reading].concat());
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
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let app = mcp_server_with(config, &pool);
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
    let note_tool = catalog
        .find_tool("add_incident_note")
        .ok_or("missing add_incident_note tool")?;
    let note = json!({ "incidentId": Uuid::new_v4(), "note": "Rolled back the deploy." });
    let note = note.as_object().ok_or("an object")?;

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
        .execute_tool(note_tool, note, &ro_master_ctx)
        .await
        .err()
        .ok_or("expected read-only master-admin write to be refused")?;
    assert_eq!(err, "This connection was authorized as read-only, and this tool makes changes. The user must authorize read and write access to use it.");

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
            .execute_tool(note_tool, note, &oauth_ctx)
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
            .execute_tool(note_tool, note, &api_key_ctx)
            .await
            .err()
            .ok_or_else(|| format!("expected API key resolver failure for {expected_substr}"))?;
        assert!(err.contains(expected_substr), "got: {err}");
    }
    Ok(())
}

#[tokio::test]
async fn pg_mcp_backend_and_oauth_store_error_paths() -> TestResult {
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

    // 1. PgMcpOAuthStore::pool() + invalid UUID branches + delete_expired_token + PgProjectDirectory empty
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

/// Live PostgreSQL regression test for `#21699`: connecting an MCP client,
/// client-initiated token revocation (`/mcp/oauth/revoke`), replacing an earlier
/// grant on reconnect, and replay revocation must all go through `PgService` so
/// the project audit log records every Create and Delete with the right actor
/// attribution.
#[tokio::test]
async fn pg_oauth_store_emits_audit_events_for_connect_client_revoke_replacement_and_replay(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id, _) =
        seed_project_and_user(&pool, "Audit Co", "audit-co", "auditor@oauth.test").await?;

    let audit = Arc::new(RecordingAuditEmitter::default());
    let mut cfg = test_service_config();
    cfg.audit_emitter = Some(audit.clone());
    let service = service_on(&pool, cfg);

    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "mcp-oauth-audit-key".to_owned(),
    ));
    let live_access = Arc::new(PgLiveAccessChecker::new(pool.clone(), resolver));
    let oauth_store = Arc::new(PgMcpOAuthStore::with_service(pool.clone(), service));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
    let oauth = Arc::new(McpOAuthServer::with_store(
        McpOAuthConfig::new("https", "oneuptime.test", "mcp-oauth-audit-key"),
        Arc::new(CimdResolver::new()),
        live_access,
        Arc::new(McpRateLimiter::new(cache)),
        oauth_store,
    ));

    let t0 = Utc::now();
    let reg = oauth
        .register_client(
            ClientMetadata::parse_registration_request(&json!({
                "client_name": "Lab Client",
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

    let authorize_and_consent = |verifier: &str, now: chrono::DateTime<Utc>| {
        let oauth = Arc::clone(&oauth);
        let client_id = reg.client_id.clone();
        let challenge = Pkce::compute_challenge(verifier);
        let user_s = user_id.to_string();
        let project_s = project_id.to_string();
        async move {
            let auth_req = oauth
                .check_authorization(AuthorizeParams {
                    response_type: "code".to_owned(),
                    client_id,
                    redirect_uri: "http://127.0.0.1:4321/callback".to_owned(),
                    code_challenge: challenge,
                    code_challenge_method: "S256".to_owned(),
                    scope: ParamValue::Text("mcp:read".to_owned()),
                    state: ParamValue::Text("csrf-audit".to_owned()),
                    resource: Some("https://oneuptime.test/mcp".to_owned()),
                })
                .await
                .map_err(|r| format!("{r:?}"))?;
            let code = oauth
                .grant_consent(
                    &auth_req,
                    &user_s,
                    &project_s,
                    auth_req.scopes.clone(),
                    None,
                    now,
                )
                .await
                .map_err(|e| format!("{e:?}"))?;
            Ok::<String, Box<dyn std::error::Error>>(code)
        }
    };

    // 1. Connect + exchange + client-initiated revoke -> Create (User) + Delete (McpClient)
    let v1 = "1".repeat(64);
    let code1 = authorize_and_consent(&v1, t0).await?;
    let tok1 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_owned(),
                code: Some(code1),
                redirect_uri: Some("http://127.0.0.1:4321/callback".to_owned()),
                code_verifier: Some(v1),
                client_id: None,
                client_secret: None,
                refresh_token: None,
                scope: ParamValue::Absent,
                resource: None,
            },
            Some(&basic),
            t0,
        )
        .await?;

    let events = audit.events();
    assert_eq!(events.len(), 1, "expected Create audit event: {events:?}");
    let create1 = &events[0];
    assert_eq!(create1.table_name, "McpOAuthGrant");
    assert_eq!(create1.operation, "create");
    assert_eq!(
        create1.tenant_id.as_deref(),
        Some(project_id.to_string().as_str())
    );
    assert_eq!(
        create1.user_id.as_deref(),
        Some(user_id.to_string().as_str())
    );
    assert_eq!(create1.actor_type, "User");
    assert_eq!(create1.user_type(), "User");
    let grant1_id = create1.record_id.clone();

    oauth
        .revoke_token(
            RevocationParams {
                token: Some(tok1.refresh_token.clone()),
                client_id: None,
                client_secret: None,
            },
            Some(&basic),
        )
        .await?;

    let events = audit.events();
    assert_eq!(
        events.len(),
        2,
        "expected client Delete audit event: {events:?}"
    );
    let revoke1 = &events[1];
    assert_eq!(revoke1.table_name, "McpOAuthGrant");
    assert_eq!(revoke1.operation, "delete");
    assert_eq!(revoke1.record_id, grant1_id);
    assert_eq!(
        revoke1.tenant_id.as_deref(),
        Some(project_id.to_string().as_str())
    );
    assert_eq!(
        revoke1.user_id.as_deref(),
        Some(user_id.to_string().as_str())
    );
    assert_eq!(revoke1.actor_type, "McpClient");
    assert_eq!(revoke1.user_type(), "User");
    assert_eq!(revoke1.mcp_oauth_grant_id(), Some(grant1_id.as_str()));
    assert_eq!(revoke1.mcp_client_name.as_deref(), Some("Lab Client"));
    let deletes = audit.deletes();
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].1.get("name"), Some(&json!("Lab Client")));

    // Revoking the same token again is idempotent and emits no duplicate delete audit event.
    oauth
        .revoke_token(
            RevocationParams {
                token: Some(tok1.refresh_token),
                client_id: None,
                client_secret: None,
            },
            Some(&basic),
        )
        .await?;
    assert_eq!(audit.events().len(), 2);

    // 2. Connect grant2, then reconnect grant3 -> grant3 exchange replaces grant2 (System Delete)
    let v2 = "2".repeat(64);
    let code2 = authorize_and_consent(&v2, t0 + ChronoDuration::seconds(5)).await?;
    let _tok2 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_owned(),
                code: Some(code2),
                redirect_uri: Some("http://127.0.0.1:4321/callback".to_owned()),
                code_verifier: Some(v2),
                client_id: None,
                client_secret: None,
                refresh_token: None,
                scope: ParamValue::Absent,
                resource: None,
            },
            Some(&basic),
            t0 + ChronoDuration::seconds(5),
        )
        .await?;
    let grant2_id = audit.events()[2].record_id.clone();

    let v3 = "3".repeat(64);
    let code3 = authorize_and_consent(&v3, t0 + ChronoDuration::seconds(10)).await?;
    let _tok3 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_owned(),
                code: Some(code3.clone()),
                redirect_uri: Some("http://127.0.0.1:4321/callback".to_owned()),
                code_verifier: Some(v3.clone()),
                client_id: None,
                client_secret: None,
                refresh_token: None,
                scope: ParamValue::Absent,
                resource: None,
            },
            Some(&basic),
            t0 + ChronoDuration::seconds(10),
        )
        .await?;

    let events = audit.events();
    assert_eq!(
        events.len(),
        5,
        "expected create2, create3, delete(grant2): {events:?}"
    );
    let grant3_id = events[3].record_id.clone();
    let replaced = &events[4];
    assert_eq!(replaced.table_name, "McpOAuthGrant");
    assert_eq!(replaced.operation, "delete");
    assert_eq!(replaced.record_id, grant2_id);
    assert_eq!(
        replaced.tenant_id.as_deref(),
        Some(project_id.to_string().as_str())
    );
    assert_eq!(replaced.actor_type, "System");
    assert!(replaced.user_id.is_none());

    // Verify all tokens of replaced grant2 were soft-deleted in the same transaction.
    let live_grant2_tokens: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "McpOAuthToken" WHERE "mcpOAuthGrantId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::parse_str(&grant2_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(live_grant2_tokens, 0);

    // 3. Replaying spent code3 revokes grant3 and emits a System Delete audit event.
    let replay = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_owned(),
                code: Some(code3),
                redirect_uri: Some("http://127.0.0.1:4321/callback".to_owned()),
                code_verifier: Some(v3),
                client_id: None,
                client_secret: None,
                refresh_token: None,
                scope: ParamValue::Absent,
                resource: None,
            },
            Some(&basic),
            t0 + ChronoDuration::seconds(15),
        )
        .await;
    assert!(replay.is_err());

    let events = audit.events();
    assert_eq!(
        events.len(),
        6,
        "expected replay Delete audit event: {events:?}"
    );
    let replayed = &events[5];
    assert_eq!(replayed.table_name, "McpOAuthGrant");
    assert_eq!(replayed.operation, "delete");
    assert_eq!(replayed.record_id, grant3_id);
    assert_eq!(
        replayed.tenant_id.as_deref(),
        Some(project_id.to_string().as_str())
    );
    assert_eq!(replayed.actor_type, "System");
    Ok(())
}
