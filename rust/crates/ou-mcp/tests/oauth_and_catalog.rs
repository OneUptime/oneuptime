use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use http_body_util::BodyExt as _;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::UserPermission;
use ou_http_kit::AllowlistEntry;
use ou_mcp::*;
use serde_json::{json, Map, Value};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

#[derive(Debug)]
struct AlwaysFailingCache;

#[async_trait]
impl CacheBackend for AlwaysFailingCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("redis offline".to_string()))
    }
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("redis offline".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("redis offline".to_string()))
    }
}

#[derive(Debug)]
struct MockCimdDns {
    ip: IpAddr,
}

#[async_trait]
impl CimdDnsLookup for MockCimdDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
        Ok(vec![self.ip])
    }
}

/// The member the OAuth flow signs in, and the project their grant is for: ids as the API reads
/// them in a delegation token, which refuses any other.
const MEMBER: &str = "a0000000-0000-4000-8000-000000000001";
const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";

fn live_member(user_id: &str) -> LiveUserAccess {
    LiveUserAccess {
        user_id: user_id.to_string(),
        user_email: format!("{user_id}@example.com"),
        user_name: "Alice SRE".to_string(),
        user_active: true,
        is_project_member: true,
        project_active: true,
        has_authorize_mcp_permission: true,
        sso_fresh: true,
        permissions: vec![UserPermission::allow("ProjectOwner")],
    }
}

#[tokio::test]
async fn oauth_pkce_dcr_cimd_refresh_replay_and_delegation_lifecycle(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Secret prefixes, shapes, constant-time SHA-256 comparison & scopes
    let ac = McpOAuthSecret::mint(McpOAuthTokenType::AuthorizationCode);
    let at = McpOAuthSecret::mint(McpOAuthTokenType::AccessToken);
    let rt = McpOAuthSecret::mint(McpOAuthTokenType::RefreshToken);
    let cs = McpOAuthSecret::mint_client_secret();
    assert!(McpOAuthSecret::is_valid_shape(
        &ac,
        McpOAuthTokenType::AuthorizationCode
    ));
    assert!(McpOAuthSecret::is_valid_shape(
        &at,
        McpOAuthTokenType::AccessToken
    ));
    assert!(McpOAuthSecret::is_valid_shape(
        &rt,
        McpOAuthTokenType::RefreshToken
    ));
    assert!(McpOAuthSecret::is_valid_client_secret_shape(&cs));
    assert!(McpOAuthSecret::looks_like_access_token(&at));
    assert!(!McpOAuthSecret::looks_like_access_token(&rt));
    assert!(McpOAuthSecret::looks_like_issued_secret(&cs));
    assert!(McpOAuthSecret::is_hash_equal(
        &McpOAuthSecret::hash(&at),
        &McpOAuthSecret::hash(&at)
    ));
    assert!(!McpOAuthSecret::is_hash_equal("abc", "abcd"));

    let (scopes, unknown) = McpOAuthScope::parse_list("offline_access mcp:write bad:scope");
    assert_eq!(
        scopes,
        vec![McpOAuthScope::Write, McpOAuthScope::OfflineAccess]
    );
    assert_eq!(unknown, vec!["bad:scope".to_string()]);
    assert!(McpOAuthScope::grants_read(&scopes)); // mcp:write implies mcp:read!
    assert!(McpOAuthScope::grants_write(&scopes));

    // 2. PKCE S256 & Redirect URI validation
    let verifier = "a".repeat(64);
    let challenge = Pkce::compute_challenge(&verifier);
    assert!(Pkce::verify(&verifier, &challenge));
    assert!(!Pkce::verify("too-short", &challenge));
    assert!(!Pkce::verify(&"b".repeat(64), &challenge));
    assert!(validate_redirect_uri("https://client.example.com/cb").is_ok());
    assert!(validate_redirect_uri("http://127.0.0.1:8787/cb").is_ok());
    assert!(validate_redirect_uri("http://localhost:8787/cb").is_ok());
    assert!(validate_redirect_uri("http://[::1]:8787/cb").is_ok());
    assert!(validate_redirect_uri("http://evil.example.com/cb").is_err());
    assert!(validate_redirect_uri("https://client.example.com/cb#frag").is_err());

    // 3. CIMD URL validation (rejects http, root, userinfo, fragment, dot-segments including %2e, >500 chars)
    assert!(CimdResolver::is_metadata_document_url(
        "https://claude.ai/oauth/mcp-client.json"
    ));
    assert!(!CimdResolver::is_metadata_document_url(
        "http://claude.ai/oauth/mcp-client.json"
    ));
    assert!(!CimdResolver::is_metadata_document_url(
        "https://claude.ai/"
    ));
    assert!(!CimdResolver::is_metadata_document_url(
        "https://user:pass@claude.ai/client.json"
    ));
    assert!(!CimdResolver::is_metadata_document_url(
        "https://claude.ai/client.json#frag"
    ));
    assert!(!CimdResolver::is_metadata_document_url(
        "https://claude.ai/a/../client.json"
    ));
    assert!(!CimdResolver::is_metadata_document_url(
        "https://claude.ai/a/%2e%2e/client.json"
    ));
    assert!(!CimdResolver::is_metadata_document_url(&format!(
        "https://a.com/{}",
        "x".repeat(500)
    )));

    // 4. CIMD live fetch + Cache-Control max-age + LRU hit + negative cache on invalid document
    let cimd_hits = Arc::new(AtomicU32::new(0));
    let cimd_hits_c = Arc::clone(&cimd_hits);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let valid_url = format!("http://cimd.test:{port}/client.json");
    let valid_url_c = valid_url.clone();
    let bad_url = format!("http://cimd.test:{port}/bad-client.json");
    let cimd_app = Router::new()
        .route(
            "/client.json",
            get(move || {
                let hits = Arc::clone(&cimd_hits_c);
                let u = valid_url_c.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        [(header::CACHE_CONTROL, "public, max-age=1200")],
                        Json(json!({
                            "client_id": u,
                            "client_name": "Claude Desktop",
                            "redirect_uris": ["http://127.0.0.1:9999/cb"],
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                }
            }),
        )
        .route(
            "/bad-client.json",
            get(|| async {
                Json(json!({
                    "client_id": "https://wrong.id/client.json",
                    "redirect_uris": ["https://ok.example/cb"],
                    "token_endpoint_auth_method": "none"
                }))
            }),
        );
    let cimd_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, cimd_app).await;
    });

    let cimd_resolver = Arc::new(CimdResolver::new().with_test_transport(
        Arc::new(MockCimdDns {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        }),
        vec![AllowlistEntry::ExactHost("cimd.test".to_string())],
        true,
    ));
    let c1 = cimd_resolver.resolve(&valid_url).await?;
    assert_eq!(c1.client_name, "Claude Desktop");
    assert!(c1.is_cimd);
    // Second resolve hits cache without extra HTTP call!
    let _c2 = cimd_resolver.resolve(&valid_url).await?;
    assert_eq!(cimd_hits.load(Ordering::SeqCst), 1);
    // Mismatched client_id fails and negative-caches
    assert!(cimd_resolver.resolve(&bad_url).await.is_err());
    cimd_srv.abort();

    // 5. Full OAuth 2.1 flow: DCR -> Authorize (reject plain!) -> Consent -> Token -> Refresh -> Replay Revocation -> Live Checks -> 60s Delegation Token
    let cfg = McpOAuthConfig::new("https", "oneuptime.example.com", "signing-secret-123");
    assert_eq!(cfg.issuer(), "https://oneuptime.example.com/mcp");
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let rl = Arc::new(McpRateLimiter::new(cache));
    let live = Arc::new(InMemoryLiveAccessChecker::new());
    live.upsert(PROJECT, live_member(MEMBER));
    let oauth = Arc::new(McpOAuthServer::new(cfg, cimd_resolver, live.clone(), rl));

    let t0 = Utc
        .with_ymd_and_hms(2026, 7, 1, 12, 0, 0)
        .single()
        .ok_or("t0")?;

    // DCR confidential client (client_secret_basic)
    let reg = oauth
        .register_client(
            ClientMetadata::parse_registration_request(&json!({
                "client_name": "Cursor IDE",
                "redirect_uris": ["http://127.0.0.1:4567/callback"],
                "token_endpoint_auth_method": "client_secret_basic",
            }))?,
            t0,
        )
        .await?;
    let client_secret = reg.client_secret.clone().ok_or("expected client_secret")?;

    let authorize = |method: &str, scope: &str, state: &str, resource: Option<&str>| {
        let oauth = Arc::clone(&oauth);
        let params = AuthorizeParams {
            response_type: "code".to_string(),
            client_id: reg.client_id.clone(),
            redirect_uri: "http://127.0.0.1:4567/callback".to_string(),
            code_challenge: challenge.clone(),
            code_challenge_method: method.to_string(),
            scope: ParamValue::Text(scope.to_string()),
            state: ParamValue::Text(state.to_string()),
            resource: resource.map(str::to_string),
        };
        async move { oauth.check_authorization(params).await }
    };

    // PKCE `plain` MUST be rejected - and the verified client is told so, with its state.
    let plain_err = authorize(
        "plain",
        "mcp:read mcp:write",
        "st-1",
        Some("https://oneuptime.example.com/mcp"),
    )
    .await;
    assert!(matches!(
        plain_err,
        Err(AuthorizationRefusal::Client { ref state, ref error, .. })
            if state.as_deref() == Some("st-1") && error.code == "invalid_request"
    ));

    // Valid S256 authorize -> the ticket the consent page reads -> deny path
    let deny_req = authorize("S256", "mcp:read", "st-deny", None)
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    let ticket = deny_req
        .to_ticket(&oauth.config.token_signing_key, t0)
        .ok_or("ticket")?;
    let read_back =
        McpOAuthAuthorizationRequest::from_ticket(&ticket, &oauth.config.token_signing_key, t0)
            .ok_or("read back")?;
    assert_eq!(read_back.client_name, "Cursor IDE");
    let deny_redir = error_redirect(
        &oauth.config,
        &read_back.redirect_uri,
        read_back.state.as_deref(),
        "access_denied",
        "The request was denied.",
    )
    .ok_or("deny redirect")?;
    assert!(deny_redir.contains("error=access_denied") && deny_redir.contains("iss="));

    // Valid S256 authorize -> approve -> token exchange
    let auth_req = authorize(
        "S256",
        "mcp:read mcp:write offline_access",
        "st-ok",
        Some("https://oneuptime.example.com/mcp"),
    )
    .await
    .map_err(|refusal| format!("{refusal:?}"))?;
    let code = oauth
        .grant_consent(
            &auth_req,
            MEMBER,
            PROJECT,
            auth_req.scopes.clone(),
            None,
            t0,
        )
        .await?;
    let redir = success_redirect(&oauth.config, &auth_req, &code).ok_or("redirect")?;
    assert!(redir.contains(&code) && redir.contains("iss="));

    let basic = format!(
        "Basic {}",
        STANDARD.encode(format!("{}:{client_secret}", reg.client_id))
    );

    // Wrong PKCE verifier rejected, and the code is spent by the attempt: a code gets one
    // (TokenEndpoint.exchangeAuthorizationCode).
    let code_exchange = |code: &str, verifier: String| TokenEndpointParams {
        grant_type: "authorization_code".to_string(),
        code: Some(code.to_string()),
        redirect_uri: Some("http://127.0.0.1:4567/callback".to_string()),
        code_verifier: Some(verifier),
        ..TokenEndpointParams::default()
    };
    assert!(oauth
        .exchange_token(
            code_exchange(&code, "b".repeat(64)),
            Some(basic.as_str()),
            t0
        )
        .await
        .is_err());
    assert!(oauth
        .exchange_token(
            code_exchange(&code, verifier.clone()),
            Some(basic.as_str()),
            t0
        )
        .await
        .is_err());
    let auth_req = authorize("S256", "mcp:read mcp:write offline_access", "st-ok", None)
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    let code = oauth
        .grant_consent(
            &auth_req,
            MEMBER,
            PROJECT,
            auth_req.scopes.clone(),
            None,
            t0,
        )
        .await?;

    // Valid exchange
    let tok1 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_string(),
                code: Some(code.clone()),
                redirect_uri: Some("http://127.0.0.1:4567/callback".to_string()),
                code_verifier: Some(verifier.clone()),
                refresh_token: None,
                client_id: None,
                client_secret: None,
                resource: None,
                scope: ParamValue::Absent,
            },
            Some(basic.as_str()),
            t0,
        )
        .await?;
    assert!(McpOAuthSecret::is_valid_shape(
        &tok1.access_token,
        McpOAuthTokenType::AccessToken
    ));
    assert!(McpOAuthSecret::is_valid_shape(
        &tok1.refresh_token,
        McpOAuthTokenType::RefreshToken
    ));
    assert_eq!(tok1.expires_in, ACCESS_TOKEN_TTL_SECS);

    // Live uncached access authentication + 60s McpDelegationToken (NOT raw access token)
    let principal = oauth
        .authenticate_access_token(&tok1.access_token, t0)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_ne!(principal.delegation_token, tok1.access_token);
    assert!(principal.can_write);
    let delegation = oauth.verify_delegation_token(&principal.delegation_token, t0)?;
    assert_eq!(
        (
            delegation.grant_id,
            delegation.user_id,
            delegation.project_id
        ),
        (
            principal.grant_id.clone(),
            MEMBER.to_string(),
            PROJECT.to_string()
        )
    );
    // Delegation token expires after 60s!
    assert!(oauth
        .verify_delegation_token(
            &principal.delegation_token,
            t0 + ChronoDuration::seconds(61)
        )
        .is_err());

    // Uncached live check immediately blocks revoked user/SSO!
    let mut stale_sso = live_member(MEMBER);
    stale_sso.sso_fresh = false;
    live.upsert(PROJECT, stale_sso);
    assert!(oauth
        .authenticate_access_token(&tok1.access_token, t0)
        .await
        .is_err());
    live.upsert(PROJECT, live_member(MEMBER));

    // Refresh rotation -> reuse INSIDE 60s grace does NOT revoke new family -> reuse OUTSIDE 60s grace REVOKES ENTIRE FAMILY!
    let t_rot = t0 + ChronoDuration::minutes(10);
    let tok2 = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "refresh_token".to_string(),
                code: None,
                redirect_uri: None,
                code_verifier: None,
                refresh_token: Some(tok1.refresh_token.clone()),
                client_id: None,
                client_secret: None,
                resource: None,
                scope: ParamValue::Absent,
            },
            Some(basic.as_str()),
            t_rot,
        )
        .await?;
    assert_ne!(tok2.refresh_token, tok1.refresh_token);

    // Replay old rt1 within 60s grace: a retry whose answer was lost gets a pair of its own
    // (TokenEndpoint.exchangeRefreshToken), and tok2 STILL works.
    let tok2b = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "refresh_token".to_string(),
                code: None,
                redirect_uri: None,
                code_verifier: None,
                refresh_token: Some(tok1.refresh_token.clone()),
                client_id: None,
                client_secret: None,
                resource: None,
                scope: ParamValue::Absent,
            },
            Some(basic.as_str()),
            t_rot + ChronoDuration::seconds(30),
        )
        .await?;
    assert_ne!(tok2b.refresh_token, tok2.refresh_token);
    assert!(oauth
        .authenticate_access_token(&tok2.access_token, t_rot + ChronoDuration::seconds(31))
        .await
        .is_ok());

    // Replay old rt1 OUTSIDE 60s grace -> ENTIRE grant family revoked! tok2 is now dead!
    assert!(oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "refresh_token".to_string(),
                code: None,
                redirect_uri: None,
                code_verifier: None,
                refresh_token: Some(tok1.refresh_token.clone()),
                client_id: None,
                client_secret: None,
                resource: None,
                scope: ParamValue::Absent,
            },
            Some(basic.as_str()),
            t_rot + ChronoDuration::seconds(65),
        )
        .await
        .is_err());
    assert!(oauth
        .authenticate_access_token(&tok2.access_token, t_rot + ChronoDuration::seconds(66))
        .await
        .is_err());

    // 6. Fail-closed DCR rate limiter (returns 503 when cache offline)
    let failing_rl = Arc::new(McpRateLimiter::new(Arc::new(AlwaysFailingCache)));
    let dcr_err = failing_rl
        .check(McpRateLimitBucket::Register, "1.2.3.4", None)
        .await
        .err()
        .ok_or("expected fail-closed 503")?;
    assert_eq!(dcr_err, ou_mcp::RateLimitRefusal::Unavailable);
    // Fail-open buckets continue working when cache is offline
    assert!(failing_rl
        .check(McpRateLimitBucket::McpRequest, "1.2.3.4", Some("key"))
        .await
        .is_ok());

    // 7. Well-known metadata served at all 6 paths with canonical issuer even under spoofed Host header
    let state = Arc::new(McpState::new(
        McpOAuthConfig::new("https", "canonical.oneuptime.com", "sec"),
        WritePolicy::default(),
    ));
    let app = build_router(state);
    for path in [
        "/mcp/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server/mcp",
        "/mcp/.well-known/oauth-authorization-server",
        "/.well-known/oauth-authorization-server",
    ] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(header::HOST, "evil.spoofed.host")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK, "path {path}");
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("public, max-age=300")
        );
        let bytes = resp.into_body().collect().await?.to_bytes();
        let val: Value = serde_json::from_slice(&bytes)?;
        let txt = val.to_string();
        assert!(txt.contains("https://canonical.oneuptime.com/mcp"));
        assert!(!txt.contains("evil.spoofed.host"));
    }

    // parse_basic_client_auth helper
    assert_eq!(
        parse_basic_client_auth(&format!("Basic {}", STANDARD.encode("cid%201:sec%3A2")))?,
        Some(("cid 1".to_string(), "sec:2".to_string()))
    );

    Ok(())
}

#[tokio::test]
async fn schema_ir_catalog_toolsets_core_budget_policies_and_column_retry(
) -> Result<(), Box<dyn std::error::Error>> {
    let catalog = McpCatalog::build_from_schema_ir();
    assert!(catalog.pg_mcp_table_count() >= 50);
    assert!(catalog.ch_mcp_table_count() >= 5);
    assert!(catalog.total_tool_count() > 200);

    // Representative PG & CH Schema-IR generated tools
    let create_inc = catalog
        .find_tool("create_incident")
        .ok_or("create_incident")?;
    assert_eq!(create_inc.table_name.as_deref(), Some("Incident"));
    assert_eq!(create_inc.crud_api_path.as_deref(), Some("/incident"));
    assert!(create_inc.is_mutating());

    // The ClickHouse models' telemetry tools read their analytics routes: a list and a count each.
    let list_logs = catalog.find_tool("list_logs").ok_or("list_logs")?;
    assert_eq!(list_logs.table_name.as_deref(), Some("LogItemV3"));
    assert_eq!(list_logs.crud_api_path.as_deref(), Some("/logs"));
    assert!(list_logs.is_analytics && !list_logs.is_mutating());
    assert!(catalog.not_offered_yet("list_logs").is_none());
    assert!(catalog.find_tool("create_log").is_none()); // ClickHouse analytics are strictly read-only!
    assert!(catalog.not_offered_yet("create_log").is_none());

    // Critical UX/Token Budget Invariant: default `core` profile <= 60 tools AND < 64 KiB serialized!
    let core_tools = catalog.list_tools(None, WritePolicy::default());
    assert!(
        core_tools.len() <= CORE_TOOLSET_MAX_TOOLS,
        "core profile had {} tools (> 60)",
        core_tools.len()
    );
    assert!(CORE_TOOL_NAMES.len() <= CORE_TOOLSET_MAX_TOOLS);
    let core_wire: Vec<Value> = core_tools.iter().map(|t| t.to_mcp_wire_json()).collect();
    let core_bytes = serde_json::to_vec(&json!({ "tools": core_wire }))?.len();
    assert!(
        core_bytes < CORE_TOOLSET_MAX_BYTES,
        "core tools/list payload was {core_bytes} bytes (>= 64 KiB)"
    );

    // All 18 toolsets + aliases
    assert_eq!(AVAILABLE_TOOLSETS.len(), 18);
    assert_eq!(normalize_toolset_name("intelligence"), Some("sre"));
    assert_eq!(normalize_toolset_name("ai"), Some("closed-loop"));

    // `?toolsets=` read as parseToolsetsQuery reads it: split, trimmed as JavaScript trims
    // (U+FEFF is white space to it, U+0085 is not), lowercased, aliases resolved, once each.
    assert_eq!(
        parse_toolsets_param(["\u{FEFF}Incidents ,ai,AI", "closed-loop", ""]),
        Ok(Some(vec!["incidents", "closed-loop"]))
    );
    assert_eq!(parse_toolsets_param([" , ", ""]), Ok(None));
    assert_eq!(parse_toolsets_param(Vec::<&str>::new()), Ok(None));
    assert_eq!(
        parse_toolsets_param(["x\u{85}", "core", "X\u{85}"]),
        Err(vec!["x\u{85}".to_string()])
    );

    for &ts in AVAILABLE_TOOLSETS {
        let matched = catalog.list_tools(Some(&[ts]), WritePolicy::default());
        assert!(!matched.is_empty(), "toolset '{ts}' matched 0 tools");
    }

    // Write policies: MCP_READ_ONLY keeps no tool that writes, MCP_ALLOW_DESTRUCTIVE=false no
    // delete tool (and keeps the creates and updates)
    let ro_tools = catalog.list_tools(
        Some(&["all"]),
        WritePolicy {
            read_only: true,
            allow_destructive: true,
        },
    );
    assert!(ro_tools.iter().all(|t| !t.is_mutating()));

    let no_del = catalog.list_tools(
        Some(&["incidents"]),
        WritePolicy {
            read_only: false,
            allow_destructive: false,
        },
    );
    assert!(no_del.iter().all(|t| t.operation != McpOperation::Delete));
    assert!(no_del.iter().any(|t| t.name == "create_incident"));

    // AlwaysAskWrites refusals
    let accept_data = Map::from_iter([("status".to_string(), json!("Accepted"))]);
    let err1 = check_always_ask_writes(
        "DataSecurityIssue",
        McpOperation::Update,
        Some(&accept_data),
    )
    .err()
    .ok_or("expected AlwaysAsk refusal")?;
    assert!(err1.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX));

    let suppress_data = Map::from_iter([("isSuppressed".to_string(), json!(true))]);
    assert!(check_always_ask_writes(
        "DataSecurityFinding",
        McpOperation::Update,
        Some(&suppress_data)
    )
    .is_err());
    assert!(
        check_always_ask_writes("DataSecurityResidencyRule", McpOperation::Create, None).is_err()
    );
    // Benign DataSecurityIssue update (e.g. assigning owner) is still allowed!
    let assign_data = Map::from_iter([("title".to_string(), json!("Renamed"))]);
    assert!(check_always_ask_writes(
        "DataSecurityIssue",
        McpOperation::Update,
        Some(&assign_data)
    )
    .is_ok());

    // 10-attempt restricted-column stripping read retry
    let (val, stripped) = execute_read_with_column_retry(
        vec![
            "a".to_string(),
            "secret1".to_string(),
            "secret2".to_string(),
        ],
        |cols| async move {
            if cols.contains(&"secret1".to_string()) {
                return Err(BackendReadError::RestrictedColumn("secret1".to_string()));
            }
            if cols.contains(&"secret2".to_string()) {
                return Err(BackendReadError::RestrictedColumn("secret2".to_string()));
            }
            Ok(json!({ "cols": cols }))
        },
    )
    .await?;
    assert_eq!(stripped, vec!["secret1".to_string(), "secret2".to_string()]);
    assert_eq!(val["cols"], json!(["a"]));

    // Exhausting >10 restricted columns returns clean error
    let many_cols: Vec<String> = (0..12).map(|i| format!("c{i}")).collect();
    let too_many = execute_read_with_column_retry(many_cols, |cols| async move {
        Err(BackendReadError::RestrictedColumn(
            cols.first().cloned().unwrap_or_default(),
        ))
    })
    .await;
    assert!(too_many.is_err());

    Ok(())
}

fn context(project: Option<&str>, permissions: &[&str], can_write: bool) -> ToolExecutionContext {
    ToolExecutionContext {
        project_id: project.map(str::to_string),
        permissions: permissions
            .iter()
            .map(|p| UserPermission::allow(*p))
            .collect(),
        can_write,
        ..ToolExecutionContext::default()
    }
}

/// The catalog's own reading of names: tool suffixes, the default catalog, and the closest
/// names, scored and ordered as Node's `findClosestToolNames` orders them.
#[test]
fn the_catalog_names_tools_as_node_does() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        sanitize_tool_suffix("On-Call  Policy__Schedule!"),
        "on_call_policy_schedule"
    );
    let catalog = McpCatalog::default();
    assert_eq!(
        catalog.total_tool_count(),
        McpCatalog::build_from_schema_ir().total_tool_count()
    );
    // Every tool has a title, which `tools/list` gives beside its annotations.
    let all = catalog.list_tools(Some(&["all"]), WritePolicy::default());
    assert!(all.iter().all(|t| !t.annotations.title.is_empty()));
    // Every table gets its read tools.
    assert!(catalog.find_tool("get_on_call_policy_schedule").is_some());

    // Nothing asked, nothing suggested; a word said twice counts once; ties in collation
    // order, which puts digits before letters (and a capital after both, as `localeCompare`
    // puts it after the small letters here).
    assert!(find_closest_tool_names(" \u{FEFF}", &["list_incidents"], 5).is_empty());
    assert_eq!(
        find_closest_tool_names("list_list_incident", &["list_incidents"], 5),
        vec!["list_incidents".to_string()]
    );
    assert_eq!(
        find_closest_tool_names("abc", &["abcD", "abc2", "abc1", "zzz"], 2),
        vec!["abc1".to_string(), "abc2".to_string()]
    );
    assert_eq!(
        find_closest_tool_names("abc", &["abcD", "abc2"], 5),
        vec!["abc2".to_string(), "abcD".to_string()]
    );

    // A write OneUptime asks a person about, and the same records' other writes.
    let data = |pairs: &[(&str, Value)]| -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    };
    let open = data(&[("status", json!("Open"))]);
    assert!(
        check_always_ask_writes("DataSecurityIssue", McpOperation::Update, Some(&open)).is_ok()
    );
    let suppressed = data(&[("status", json!("SUPPRESSED"))]);
    let refusal = check_always_ask_writes(
        "DataSecurityFinding",
        McpOperation::Update,
        Some(&suppressed),
    )
    .err()
    .ok_or("a suppression asks a person")?;
    assert!(refusal.starts_with("Not done: OneUptime asks a person before this, in every mode. "));
    assert!(
        check_always_ask_writes("DataSecurityFinding", McpOperation::Update, Some(&open)).is_ok()
    );
    Ok(())
}

/// One instance of the retry, run through every path it has.
async fn read_with(
    select: &[&str],
    answers: Vec<Result<Value, BackendReadError>>,
) -> Result<(Value, Vec<String>), String> {
    let answers = std::sync::Mutex::new(answers.into_iter());
    let select = select.iter().map(|c| (*c).to_string()).collect();
    execute_read_with_column_retry(select, |_| {
        let next = answers.lock().ok().and_then(|mut a| a.next());
        async move { next.unwrap_or_else(|| Err(BackendReadError::Other("no answer".into()))) }
    })
    .await
}

#[tokio::test]
async fn a_read_strips_restricted_columns_until_it_is_answered(
) -> Result<(), Box<dyn std::error::Error>> {
    let restricted = |c: &str| Err(BackendReadError::RestrictedColumn(c.to_string()));
    assert_eq!(
        read_with(&["a", "b"], vec![restricted("b"), Ok(json!({"a": 1}))]).await,
        Ok((json!({"a": 1}), vec!["b".to_string()]))
    );
    assert_eq!(
        read_with(&["a"], vec![restricted("z")]).await,
        Err("Backend rejected column 'z' which was not in select list".to_string())
    );
    assert_eq!(
        read_with(&["a"], vec![Err(BackendReadError::Other("down".into()))]).await,
        Err("down".to_string())
    );
    let columns: Vec<String> = (0..12).map(|i| format!("c{i}")).collect();
    let refs: Vec<&str> = columns.iter().map(String::as_str).collect();
    let answers = columns.iter().map(|c| restricted(c)).collect();
    assert_eq!(
        read_with(&refs, answers).await,
        Err("Read query failed after stripping 10 restricted columns".to_string())
    );
    Ok(())
}

/// The in-memory backend the server runs tools on until they reach OneUptime's API: each tool's
/// refusals, and the reads and writes it makes of what it holds.
#[tokio::test]
async fn the_in_memory_backend_answers_and_refuses_each_tool(
) -> Result<(), Box<dyn std::error::Error>> {
    let catalog = McpCatalog::build_from_schema_ir();
    let backend = InMemoryMcpBackend::new();
    let tool = |name: &str| catalog.find_tool(name).ok_or(format!("no tool {name}"));
    let args = |v: Value| v.as_object().cloned().unwrap_or_default();
    let owner = context(Some("proj-1"), &["ProjectOwner"], true);
    let run = |name: &'static str, arguments: Value, ctx: ToolExecutionContext| {
        let (catalog, backend) = (&catalog, &backend);
        async move {
            let tool = catalog.find_tool(name).ok_or("no tool")?;
            let result = backend
                .execute_tool(catalog, tool, &args(arguments), &ctx)
                .await;
            Ok::<_, Box<dyn std::error::Error>>(result)
        }
    };

    // Who may run what.
    let reader = context(Some("proj-1"), &["ProjectOwner"], false);
    assert_eq!(
        run("create_incident", json!({}), reader).await?,
        Err("Read-only credentials cannot execute mutating tools.".to_string())
    );
    let member = context(Some("proj-1"), &["SomeOtherPermission"], true);
    assert_eq!(
        run("list_incidents", json!({}), member).await?,
        Err("Insufficient RBAC permissions to invoke 'list_incidents'.".to_string())
    );
    let admin = context(Some("proj-1"), &["ProjectAdmin"], true);
    assert!(run("list_incidents", json!({}), admin).await?.is_ok());
    let mut master = context(None, &[], true);
    master.is_master_admin = true;
    assert_eq!(
        run("list_incidents", json!({}), master).await?,
        Err("projectId required".to_string())
    );

    // The helpers.
    let listed = run("oneuptime_list_resources", json!({}), owner.clone()).await??;
    assert!(listed["postgresTables"]
        .as_array()
        .is_some_and(|t| !t.is_empty()));
    // Telemetry is listed apart, with the tools that read it.
    assert!(listed["telemetryTables"]
        .as_array()
        .is_some_and(|t| !t.is_empty()));
    assert_eq!(
        run("oneuptime_describe_resource", json!({}), owner.clone()).await?,
        Err(
            "Unknown resource undefined. Use oneuptime_list_resources to see the resources."
                .to_string()
        )
    );
    assert_eq!(
        run(
            "oneuptime_describe_resource",
            json!({"tableName": "Nope"}),
            owner.clone()
        )
        .await?,
        Err(
            "Unknown resource \"Nope\". Use oneuptime_list_resources to see the resources."
                .to_string()
        )
    );
    for (table, kind) in [("Incident", "postgres"), ("LogItemV3", "clickhouse")] {
        let described = run(
            "oneuptime_describe_resource",
            json!({ "tableName": table }),
            owner.clone(),
        )
        .await??;
        assert_eq!(described["kind"], json!(kind), "{table}");
        assert!(described["columns"]
            .as_array()
            .is_some_and(|c| !c.is_empty()));
    }

    // Creates, reads, lists, updates and deletes, and what each needs.
    assert_eq!(
        run("create_incident", json!({}), owner.clone()).await?,
        Err("data object is required".to_string())
    );
    assert_eq!(
        run("get_incident", json!({"id": "missing"}), owner.clone()).await?,
        Err("Incident 'missing' not found".to_string())
    );
    backend.seed_record("proj-1", "Incident", "plain", json!("not an object"));
    assert_eq!(
        run("get_incident", json!({"id": "plain"}), owner.clone()).await??["data"],
        json!("not an object")
    );
    let page = run(
        "list_incidents",
        json!({"limit": 1, "skip": 0}),
        owner.clone(),
    )
    .await??;
    assert_eq!(
        (page["count"].clone(), page["limit"].clone()),
        (json!(1), json!(1))
    );
    for (name, arguments, refusal) in [
        ("update_incident", json!({}), "id is required"),
        (
            "update_incident",
            json!({"id": "plain"}),
            "data object is required",
        ),
        (
            "update_incident",
            json!({"id": "gone", "data": {}}),
            "Incident 'gone' not found",
        ),
        ("delete_incident", json!({}), "id is required"),
    ] {
        assert_eq!(
            run(name, arguments, owner.clone()).await?,
            Err(refusal.to_string()),
            "{name}"
        );
    }
    assert!(tool("count_incidents").is_ok());
    Ok(())
}
