use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::UserPermission;
use ou_mcp::*;
use serde_json::{json, Value};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tower::ServiceExt as _;

async fn mint_oauth_token(
    state: &McpState,
    user_id: &str,
    project_id: &str,
    scope: &str,
) -> Result<TokenEndpointResponse, Box<dyn std::error::Error>> {
    let now = Utc::now();
    let reg = state
        .oauth
        .register_client(
            ClientMetadata::parse_registration_request(&json!({
                "client_name": "Test MCP Client",
                "redirect_uris": ["http://127.0.0.1:9000/cb"],
                "token_endpoint_auth_method": "none",
            }))?,
            now,
        )
        .await?;
    let verifier = "v".repeat(50);
    let challenge = Pkce::compute_challenge(&verifier);
    let req = state
        .oauth
        .check_authorization(AuthorizeParams {
            response_type: "code".to_string(),
            client_id: reg.client_id.clone(),
            redirect_uri: "http://127.0.0.1:9000/cb".to_string(),
            code_challenge: challenge,
            code_challenge_method: "S256".to_string(),
            scope: ParamValue::Text(scope.to_string()),
            state: ParamValue::Absent,
            resource: Some(state.oauth.config.resource()),
        })
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    let code = state
        .oauth
        .grant_consent(&req, user_id, project_id, req.scopes.clone(), None, now)
        .await?;
    let tokens = state
        .oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_string(),
                code: Some(code),
                redirect_uri: Some("http://127.0.0.1:9000/cb".to_string()),
                code_verifier: Some(verifier),
                refresh_token: None,
                client_id: Some(reg.client_id),
                client_secret: None,
                resource: None,
                scope: ParamValue::Absent,
            },
            None,
            now,
        )
        .await?;
    Ok(tokens)
}

const CONSENT_SESSION_SECRET: &str = "consent-session-secret";

/// The member who connects a client, and the project the grant is for: ids as the API reads them
/// in a delegation token, which refuses any other.
const MEMBER: &str = "a0000000-0000-4000-8000-000000000001";
const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";

/// The project the member connects a client to on the consent screen: a real one, by its UUID.
const CONSENT_PROJECT: &str = "2b000000-0000-4000-8000-000000000001";

fn build_test_mcp_state(
    policy: WritePolicy,
) -> (
    Arc<McpState>,
    Arc<InMemoryMcpBackend>,
    Arc<InMemoryApiKeyVerifier>,
) {
    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key");
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let rl = Arc::new(McpRateLimiter::new(cache));
    let live = Arc::new(InMemoryLiveAccessChecker::new());
    let alice = LiveUserAccess {
        user_id: MEMBER.to_string(),
        user_email: "alice@example.com".to_string(),
        user_name: "Alice".to_string(),
        user_active: true,
        is_project_member: true,
        project_active: true,
        has_authorize_mcp_permission: true,
        sso_fresh: true,
        permissions: vec![UserPermission::allow("ProjectOwner")],
    };
    live.upsert(PROJECT, alice.clone());
    live.upsert(CONSENT_PROJECT, alice);
    let sessions = InMemoryAuthResolver::new(CONSENT_SESSION_SECRET);
    sessions.add_project(ProjectAuthState {
        project_id: CONSENT_PROJECT.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let oauth = Arc::new(McpOAuthServer::new(
        cfg,
        Arc::new(CimdResolver::new()),
        live,
        rl,
    ));
    let backend = Arc::new(InMemoryMcpBackend::new());
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        "ro-api-key-1",
        ApiKeyIdentity {
            project_id: Some(PROJECT.to_string()),
            key_id: None,
            key_name: "RO Key".to_string(),
            permissions: vec![UserPermission::allow("ProjectMember")],
            can_write: false,
            is_master_admin: false,
        },
    );
    api_keys.insert(
        "rw-api-key-1",
        ApiKeyIdentity {
            project_id: Some(PROJECT.to_string()),
            key_id: None,
            key_name: "RW Key".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    let dns = Arc::new(StaticWebhookDnsResolver::new().with_host(
        "agent.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    ));
    let broadcaster = Arc::new(McpEventBroadcaster::new().with_dns_resolver(dns));
    let state = Arc::new(
        McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            oauth,
            policy,
            backend.clone(),
            api_keys.clone(),
        )
        .with_event_broadcaster(broadcaster)
        .with_consent_auth(Arc::new(sessions)),
    );
    (state, backend, api_keys)
}

#[tokio::test]
async fn mcp_transport_negotiation_gzip_zip_bomb_and_stateless_http(
) -> Result<(), Box<dyn std::error::Error>> {
    let (state, _, _) = build_test_mcp_state(WritePolicy::default());
    let app = build_router(Arc::clone(&state));

    // 1. GET /mcp discovery vs 405 when SSE requested
    let get_json = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp")
                .header(header::ACCEPT, "application/json")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(get_json.status(), StatusCode::OK);
    let get_sse = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp")
                .header(header::ACCEPT, "text/event-stream")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(get_sse.status(), StatusCode::METHOD_NOT_ALLOWED);

    // 2. Accept 406 & Content-Type 415 vs text/plain relabeled as JSON
    let bad_accept = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::ACCEPT, "text/html")
                .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))?,
        )
        .await?;
    assert_eq!(bad_accept.status(), StatusCode::NOT_ACCEPTABLE);

    let bad_ct = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/xml")
                .body(Body::from("<xml/>"))?,
        )
        .await?;
    assert_eq!(bad_ct.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // text/plain (Python aiohttp / OpenAI scanner compatibility) + newer protocol version downgrade!
    let text_plain = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .header(HEADER_MCP_PROTOCOL_VERSION, "2026-07-28, 2025-06-18")
                .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))?,
        )
        .await?;
    assert_eq!(text_plain.status(), StatusCode::OK);
    // Taken on the newest version spoken; as Node's SDK, the answer does not name it.
    assert!(text_plain
        .headers()
        .get(HEADER_MCP_PROTOCOL_VERSION)
        .is_none());

    // Unsupported older protocol version -> 400 on ping, but DROPPED on initialize!
    let old_ping = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(HEADER_MCP_PROTOCOL_VERSION, "2020-01-01")
                .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))?,
        )
        .await?;
    assert_eq!(old_ping.status(), StatusCode::BAD_REQUEST);

    let init_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(HEADER_MCP_PROTOCOL_VERSION, "2020-01-01")
                .header(header::ACCEPT, "text/event-stream")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(init_resp.status(), StatusCode::OK);
    assert_eq!(
        init_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    // Stateless, as Node's transport is: no session is opened.
    assert!(init_resp.headers().get(HEADER_MCP_SESSION_ID).is_none());
    let init_sse = String::from_utf8(init_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(init_sse.starts_with("event: message\ndata: "));
    assert!(init_sse.contains(LATEST_PROTOCOL_VERSION));

    // notifications/initialized -> 202 Accepted
    let notif = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                ))?,
        )
        .await?;
    assert_eq!(notif.status(), StatusCode::ACCEPTED);

    // DELETE /mcp has no session to close, and says so with a bare 200
    let del = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/mcp")
                .header(HEADER_MCP_SESSION_ID, "some-session")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(del.status(), StatusCode::OK);

    // Gzip decompression works for normal payload and blocks zip-bomb > 1 MiB with 413!
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(br#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#)?;
    let gz_ok = enc.finish()?;
    let gz_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(gz_ok))?,
        )
        .await?;
    assert_eq!(gz_resp.status(), StatusCode::OK);

    let mut bomb_enc = GzEncoder::new(Vec::new(), Compression::best());
    bomb_enc.write_all(&vec![b'A'; MAX_MCP_BODY_BYTES + 4096])?;
    let gz_bomb = bomb_enc.finish()?;
    assert!(gz_bomb.len() < 10_000); // tiny compressed wire body, >1 MiB decompressed
    let bomb_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(gz_bomb))?,
        )
        .await?;
    assert_eq!(bomb_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    Ok(())
}

#[tokio::test]
async fn mcp_request_gate_crud_audit_toolsets_events_webhooks_and_oauth_routes(
) -> Result<(), Box<dyn std::error::Error>> {
    let (state, backend, _) = build_test_mcp_state(WritePolicy::default());
    backend.restrict_column("Incident", "customFields");
    let app = build_router(Arc::clone(&state));

    let ro_tok = mint_oauth_token(&state, MEMBER, PROJECT, "mcp:read").await?;
    let rw_tok = mint_oauth_token(&state, MEMBER, PROJECT, "mcp:read mcp:write").await?;

    // 1. Unauthenticated pass-through for tools/list and public tools
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                ))?,
        )
        .await?;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await?.to_bytes())?;
    assert!(
        list_json["result"]["tools"]
            .as_array()
            .ok_or("tools")?
            .len()
            <= CORE_TOOLSET_MAX_TOOLS
    );

    let help_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"oneuptime_help","arguments":{}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(help_resp.status(), StatusCode::OK);

    // 2. Protected tool without credential -> 401 + WWW-Authenticate
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_incidents","arguments":{}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    let www = unauth
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .ok_or("missing WWW-Authenticate")?;
    assert!(www.contains(
        "resource_metadata=\"https://mcp.oneuptime.test/mcp/.well-known/oauth-protected-resource\""
    ));

    // OAuth secret in wrong header (`x-api-key`) or refresh token in Bearer -> 401
    let wrong_hdr = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(HEADER_X_API_KEY, &ro_tok.access_token)
                .body(Body::from(r#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#))?,
        )
        .await?;
    assert_eq!(wrong_hdr.status(), StatusCode::UNAUTHORIZED);

    let rt_as_bearer = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", ro_tok.refresh_token),
                )
                .body(Body::from(r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#))?,
        )
        .await?;
    assert_eq!(rt_as_bearer.status(), StatusCode::UNAUTHORIZED);

    // 3. Read-only OAuth token: read works (with delegation token + audit log), write -> 403 insufficient_scope!
    let whoami = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::AUTHORIZATION, format!("Bearer {}", ro_tok.access_token))
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"oneuptime_whoami","arguments":{}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(whoami.status(), StatusCode::OK);
    let whoami_json: Value =
        serde_json::from_slice(&whoami.into_body().collect().await?.to_bytes())?;
    let txt = whoami_json["result"]["content"][0]["text"]
        .as_str()
        .ok_or("text")?;
    assert!(txt.contains("\"hasDelegationToken\":true") && txt.contains("\"canWrite\":false"));

    let ro_write = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::AUTHORIZATION, format!("Bearer {}", ro_tok.access_token))
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"create_incident","arguments":{"data":{"title":"Outage"}}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(ro_write.status(), StatusCode::FORBIDDEN);
    assert!(ro_write
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| h.contains("insufficient_scope")));

    // 4. Read-write OAuth token: full CRUD on Schema-IR Incident + restricted column retry + resources + prompts
    let created = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::AUTHORIZATION, format!("Bearer {}", rw_tok.access_token))
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"create_incident","arguments":{"data":{"title":"API Down","customFields":{"x":1}}}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(created.status(), StatusCode::OK);
    let created_json: Value =
        serde_json::from_slice(&created.into_body().collect().await?.to_bytes())?;
    let created_inner: Value = serde_json::from_str(
        created_json["result"]["content"][0]["text"]
            .as_str()
            .ok_or("txt")?,
    )?;
    let inc_id = created_inner["_id"].as_str().ok_or("_id")?.to_string();

    // get_incident triggers restricted column strip retry for `customFields`!
    let got = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::AUTHORIZATION, format!("Bearer {}", rw_tok.access_token))
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"get_incident","arguments":{"id":inc_id}}}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(got.status(), StatusCode::OK);
    let got_json: Value = serde_json::from_slice(&got.into_body().collect().await?.to_bytes())?;
    let got_text = got_json["result"]["content"][0]["text"]
        .as_str()
        .ok_or("got_text")?;
    assert!(got_text.contains("\"strippedColumns\":[\"customFields\"]"));

    // Batch JSON-RPC: update_incident, count_incidents, delete_incident, and methods Node's
    // server does not offer (it offers tools alone)
    let batch = json!([
        {"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"update_incident","arguments":{"id":inc_id,"data":{"title":"API Recovering"}}}},
        {"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"count_incidents","arguments":{}}},
        {"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"delete_incident","arguments":{"id":inc_id}}},
        {"jsonrpc":"2.0","id":13,"method":"resources/list"},
        {"jsonrpc":"2.0","id":14,"method":"resources/read","params":{"uri":"oneuptime://schema/summary"}},
        {"jsonrpc":"2.0","id":15,"method":"prompts/list"},
        {"jsonrpc":"2.0","id":16,"method":"prompts/get","params":{"name":"slo_burn_analysis","arguments":{"service":"api"}}},
        {"jsonrpc":"2.0","id":17,"method":"unknown/method"}
    ]);
    let batch_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", rw_tok.access_token),
                )
                .body(Body::from(batch.to_string()))?,
        )
        .await?;
    assert_eq!(batch_resp.status(), StatusCode::OK);
    let batch_arr: Value =
        serde_json::from_slice(&batch_resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(batch_arr.as_array().map(Vec::len), Some(8));
    for answer in &batch_arr.as_array().ok_or("batch")?[..3] {
        assert!(answer["result"]["isError"].is_null(), "{answer}");
    }
    for answer in &batch_arr.as_array().ok_or("batch")?[3..] {
        assert_eq!(
            answer["error"],
            json!({"code": JSONRPC_METHOD_NOT_FOUND, "message": "Method not found"})
        );
    }

    // Verify audit log recorded client metadata
    let audits = state.audit_entries();
    assert!(audits.iter().any(|a| a.tool_name == "create_incident"
        && a.mcp_client_name.as_deref() == Some("Test MCP Client")));

    // 5. Explicit ?toolsets=incidents scopes BOTH tools/list and tools/call; API key pass-through
    let scoped_miss = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp?toolsets=incidents")
                .header(HEADER_X_API_KEY, "rw-api-key-1")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"list_monitors","arguments":{}}}"#,
                ))?,
        )
        .await?;
    let scoped_val: Value =
        serde_json::from_slice(&scoped_miss.into_body().collect().await?.to_bytes())?;
    assert_eq!(
        scoped_val["error"],
        json!({
            "code": JSONRPC_METHOD_NOT_FOUND,
            "message": "Tool 'list_monitors' is not enabled in the requested toolsets. Connect with ?toolsets=monitors (available in: monitors, slos, infrastructure, setup, core, or use ?toolsets=all) to enable it."
        })
    );

    // REST endpoints /mcp/tools & /mcp/health
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/mcp/tools?toolsets=ai")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(Request::builder().uri("/mcp/health").body(Body::empty())?)
            .await?
            .status(),
        StatusCode::OK
    );

    // 6. Live Closed-Loop SSE Events (/mcp/events with Last-Event-ID replay + live push)
    let _ = state
        .broadcaster
        .publish_fix_verdict(FixVerdictInput {
            project_id: PROJECT.to_string(),
            status: FixProductionVerdict::Regressed,
            pull_request_record_id: Some("pr-rec-1".to_string()),
            pull_request_number: Some(42),
            pull_request_url: None,
            ai_run_id: None,
            service_id: Some("svc-1".to_string()),
            service_name: Some("checkout".to_string()),
            code_repository_id: None,
            repository_full_name: None,
            summary: "Fix regressed".to_string(),
            details: serde_json::Map::new(),
            deep_link_url: Some("https://oneuptime.test/ai".to_string()),
            is_private_record: false,
            event_id: Some("ev-1".to_string()),
        })
        .await;
    let _ = state
        .broadcaster
        .publish_fix_verdict(FixVerdictInput {
            project_id: PROJECT.to_string(),
            status: FixProductionVerdict::Verified,
            pull_request_record_id: Some("pr-rec-2".to_string()),
            pull_request_number: Some(43),
            pull_request_url: None,
            ai_run_id: None,
            service_id: Some("svc-1".to_string()),
            service_name: Some("checkout".to_string()),
            code_repository_id: None,
            repository_full_name: None,
            summary: "Fix verified".to_string(),
            details: serde_json::Map::new(),
            deep_link_url: Some("https://oneuptime.test/ai".to_string()),
            is_private_record: false,
            event_id: Some("ev-2".to_string()),
        })
        .await;
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", ro_tok.access_token),
                )
                .header("last-event-id", "ev-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut sse_body = sse_resp.into_body();
    let first_frame = sse_body
        .frame()
        .await
        .ok_or("missing initial SSE frame")??
        .into_data()
        .map_err(|_| "expected data frame")?;
    let sse_text = String::from_utf8(first_frame.to_vec())?;
    assert!(sse_text.contains("fix.verified") && !sse_text.contains("fix.regressed"));
    assert!(sse_text.contains("retry: 5000"));
    assert!(sse_text.contains(": connected"));
    drop(sse_body);

    // 7. Signed Outbound Webhooks (/mcp/webhooks): SSRF guard, mcp:write enforcement, create/list/delete
    let wh_ro = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", ro_tok.access_token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"url":"https://agent.example.com/hook"}"#))?,
        )
        .await?;
    assert_eq!(wh_ro.status(), StatusCode::FORBIDDEN);

    let wh_ssrf = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", rw_tok.access_token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"url":"https://169.254.169.254/hook"}"#))?,
        )
        .await?;
    assert_eq!(wh_ssrf.status(), StatusCode::BAD_REQUEST);

    let wh_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", rw_tok.access_token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://agent.example.com/hook","eventTypes":["fix.regressed"]}"#,
                ))?,
        )
        .await?;
    assert_eq!(wh_create.status(), StatusCode::CREATED);
    let wh_val: Value = serde_json::from_slice(&wh_create.into_body().collect().await?.to_bytes())?;
    let wh_id = wh_val["subscription"]["id"]
        .as_str()
        .ok_or("wh_id")?
        .to_string();
    assert_eq!(wh_val["subscription"]["hasSecret"], json!(true));
    assert!(wh_val["subscription"].get("secret").is_none());
    let wh_secret = wh_val["secret"].as_str().ok_or("secret")?.to_string();
    let sig = sign_agent_webhook_payload(&wh_secret, "{}");
    assert!(sig.starts_with("sha256="));
    assert!(verify_agent_webhook_signature(&wh_secret, "{}", &sig));
    assert!(McpState::sign_webhook_payload(&wh_secret, b"{}").starts_with("sha256="));

    let wh_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/webhooks")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", ro_tok.access_token),
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(wh_list.status(), StatusCode::OK);
    let wh_list_val: Value =
        serde_json::from_slice(&wh_list.into_body().collect().await?.to_bytes())?;
    assert_eq!(wh_list_val["count"], json!(1));
    assert_eq!(wh_list_val["subscriptions"][0]["hasSecret"], json!(true));
    assert!(wh_list_val["subscriptions"][0].get("secret").is_none()); // secret masked on list!

    let wh_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/mcp/webhooks/{wh_id}"))
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", rw_tok.access_token),
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(wh_del.status(), StatusCode::OK);

    // 8. End-to-end HTTP OAuth 2.1 routes (/mcp/oauth/{register,authorize,consent/*,token,revoke})
    let reg_http = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/oauth/register")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"client_name":"HTTP Client","redirect_uris":["https://app.example.com/cb"],"token_endpoint_auth_method":"none"}"#,
                ))?,
        )
        .await?;
    assert_eq!(reg_http.status(), StatusCode::CREATED);
    assert_eq!(
        reg_http
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let reg_json: Value =
        serde_json::from_slice(&reg_http.into_body().collect().await?.to_bytes())?;
    let cid = reg_json["client_id"].as_str().ok_or("cid")?.to_string();

    let verifier = "z".repeat(48);
    let challenge = Pkce::compute_challenge(&verifier);
    let auth_http = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/oauth/authorize")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "response_type=code&client_id={cid}&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcb&code_challenge={challenge}&code_challenge_method=S256&scope=mcp%3Aread"
                )))?,
        )
        .await?;
    // On to the consent page, with the checked request as its ticket.
    assert_eq!(auth_http.status(), StatusCode::FOUND);
    let consent_page = url::Url::parse(
        auth_http
            .headers()
            .get(header::LOCATION)
            .ok_or("location")?
            .to_str()?,
    )?;
    let ticket = consent_page
        .query_pairs()
        .find(|(name, _)| name == "request")
        .map(|(_, ticket)| ticket.into_owned())
        .ok_or("ticket")?;

    // The consent screen's calls ride on the member's session (ConsentEndpoint.ts).
    let session =
        InMemoryAuthResolver::new(CONSENT_SESSION_SECRET).sign_user_jwt(&UserSessionClaims {
            user_id: MEMBER.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/mcp/oauth/consent/details")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, format!("user-token={session}"))
                    .body(Body::from(json!({ "request": ticket }).to_string()))?,
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let approve_http = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/oauth/consent/approve")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, format!("user-token={session}"))
                .body(Body::from(
                    json!({"request": ticket, "projectId": CONSENT_PROJECT, "access": "read"})
                        .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(approve_http.status(), StatusCode::OK);
    let approve_json: Value =
        serde_json::from_slice(&approve_http.into_body().collect().await?.to_bytes())?;
    let redirect_url = url::Url::parse(approve_json["redirectUrl"].as_str().ok_or("redirect")?)?;
    let code = redirect_url
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, code)| code.into_owned())
        .ok_or("code")?;

    let token_http = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/oauth/token")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "grant_type=authorization_code&code={code}&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcb&code_verifier={verifier}&client_id={cid}"
                )))?,
        )
        .await?;
    assert_eq!(token_http.status(), StatusCode::OK);
    let tok_json: Value =
        serde_json::from_slice(&token_http.into_body().collect().await?.to_bytes())?;
    let access_tok = tok_json["access_token"].as_str().ok_or("at")?.to_string();

    let revoke_http = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/oauth/revoke")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("token={access_tok}&client_id={cid}")))?,
        )
        .await?;
    assert_eq!(revoke_http.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&revoke_http.into_body().collect().await?.to_bytes())?,
        json!({})
    );

    Ok(())
}
