//! What a page that is an MCP client reads of a refusal, behind the layers the server puts around
//! every route (#17040): a browser hides `WWW-Authenticate`, which says where to sign in and what
//! access to ask for, unless `Access-Control-Expose-Headers` names it.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use ou_app::http::{wrap, HttpSettings};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::UserPermission;
use ou_mcp::{
    build_router, ApiKeyIdentity, AuthorizeParams, CimdResolver, ClientMetadata,
    InMemoryApiKeyVerifier, InMemoryLiveAccessChecker, InMemoryMcpBackend, LiveUserAccess,
    McpCatalog, McpOAuthConfig, McpOAuthServer, McpRateLimiter, McpState, ParamValue, Pkce,
    TokenEndpointParams, WritePolicy,
};
use serde_json::json;

use crate::support::{config, get, post_json, TestResult};

const MEMBER: &str = "a0000000-0000-4000-8000-000000000001";
const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";
const REDIRECT_URI: &str = "http://127.0.0.1:9000/cb";
/// The key of an API key that may do nothing.
const KEY: &str = "key-without-permissions";

/// An MCP server of one project, its member, and a key of the project that may do nothing.
fn mcp_server() -> McpState {
    let members = InMemoryLiveAccessChecker::new();
    members.upsert(
        PROJECT,
        LiveUserAccess {
            user_id: MEMBER.to_string(),
            user_email: "alex@example.com".to_string(),
            user_name: "Alex".to_string(),
            user_active: true,
            is_project_member: true,
            project_active: true,
            has_authorize_mcp_permission: true,
            sso_fresh: true,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
    );
    let keys = InMemoryApiKeyVerifier::new();
    keys.insert(
        KEY,
        ApiKeyIdentity {
            project_id: Some(PROJECT.to_string()),
            key_id: None,
            key_name: "Key".to_string(),
            permissions: Vec::new(),
            can_write: false,
            is_master_admin: false,
        },
    );
    let oauth = McpOAuthServer::new(
        McpOAuthConfig::new("https", "oneuptime.example.com", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(members),
        Arc::new(McpRateLimiter::new(Arc::new(LocalCacheBackend::new(1000)))),
    );
    McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        Arc::new(oauth),
        WritePolicy::default(),
        Arc::new(InMemoryMcpBackend::new()),
        Arc::new(keys),
    )
}

/// An access token of the member's, for reading only.
async fn read_only_token(oauth: &McpOAuthServer) -> TestResult<String> {
    let now = Utc::now();
    let client = json!({
        "client_name": "A page",
        "redirect_uris": [REDIRECT_URI],
        "token_endpoint_auth_method": "none",
    });
    let client = oauth
        .register_client(ClientMetadata::parse_registration_request(&client)?, now)
        .await?;
    let verifier = "v".repeat(50);
    let request = oauth
        .check_authorization(AuthorizeParams {
            response_type: "code".to_string(),
            client_id: client.client_id.clone(),
            redirect_uri: REDIRECT_URI.to_string(),
            code_challenge: Pkce::compute_challenge(&verifier),
            code_challenge_method: "S256".to_string(),
            scope: ParamValue::Text("mcp:read".to_string()),
            state: ParamValue::Absent,
            resource: Some(oauth.config.resource()),
        })
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    let code = oauth
        .grant_consent(&request, MEMBER, PROJECT, request.scopes.clone(), None, now)
        .await?;
    let tokens = oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_string(),
                code: Some(code),
                redirect_uri: Some(REDIRECT_URI.to_string()),
                code_verifier: Some(verifier),
                refresh_token: None,
                client_id: Some(client.client_id),
                client_secret: None,
                resource: None,
                scope: ParamValue::Absent,
            },
            None,
            now,
        )
        .await?;
    Ok(tokens.access_token)
}

#[tokio::test]
async fn a_page_can_read_where_to_sign_in_and_what_to_ask_for() -> TestResult {
    let mcp = Arc::new(mcp_server());
    let reader = format!("Bearer {}", read_only_token(&mcp.oauth).await?);
    let env = EnvSource::from_pairs([("HOST", "oneuptime.example.com")]);
    let server = wrap(build_router(mcp), &HttpSettings::new(&config(&env)?, &env));

    let create = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "create_incident", "arguments": {"data": {"title": "Shop is down"}},
    }});
    let webhook = json!({"url": "https://hooks.example.com/oneuptime"});
    let reader = [("authorization", reader.as_str())];
    let key = [("x-api-key", KEY)];
    let nothing: [(&str, &str); 0] = [];
    for (method, path, body, credential, status) in [
        (Method::POST, "/mcp", &create, &nothing[..], 401),
        (Method::POST, "/mcp", &create, &reader[..], 403),
        (Method::GET, "/mcp/events", &create, &nothing[..], 401),
        (Method::GET, "/mcp/events", &create, &key[..], 403),
        (Method::POST, "/mcp/webhooks", &webhook, &nothing[..], 401),
        (Method::POST, "/mcp/webhooks", &webhook, &reader[..], 403),
    ] {
        let refused = if method == Method::GET {
            get(&server, path, credential).await?
        } else {
            post_json(&server, path, body, credential).await?
        };
        assert_eq!(refused.status, status, "{path}: {}", refused.body);
        assert_eq!(
            refused.header("access-control-expose-headers"),
            "x-oneuptime-replay-directive,x-oneuptime-replay-config-epoch,x-oneuptime-replay-reason,Retry-After,x-oneuptime-fields-left-out,x-oneuptime-write-warning,x-request-id, WWW-Authenticate",
            "{path}"
        );
        if credential != &key[..] {
            assert!(
                refused
                    .header("www-authenticate")
                    .contains("scope=\"mcp:read mcp:write\""),
                "{path}: {}",
                refused.header("www-authenticate")
            );
        }
    }

    // What the other routes expose is as it was.
    let health = get(&server, "/mcp/health", &[]).await?;
    assert_eq!(health.status, StatusCode::OK);
    assert!(health
        .header("access-control-expose-headers")
        .ends_with("x-request-id"));
    Ok(())
}
