//! `POST /api/video-call-connection/test`, the button in the form of a video call connection
//! (#17037): the provider is asked only with settings that could be saved.

use crate::common::{self, send_json, user_headers, TestResult};
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use ou_crypto::encrypt as encrypt_secret;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, PlatformConfig, PlatformDomainState,
};
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::video_call_oauth::{LiveVideoCallOAuthProvider, VideoCallOAuthConfig};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const PATH: &str = "/api/video-call-connection/test";

/// A stand-in for Zoom and Microsoft, and the paths it was asked for.
async fn provider() -> std::io::Result<(String, Arc<Mutex<Vec<String>>>)> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asks = Arc::clone(&asked);
    let app = Router::new().fallback(move |uri: Uri| async move {
        asks.lock().push(uri.path().to_string());
        Json(json!({
            "access_token": "token", "expires_in": 3600,
            "id": 987654321, "join_url": "https://zoom.us/j/987654321",
        }))
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((origin, asked))
}

#[tokio::test]
async fn settings_that_cannot_be_saved_never_reach_the_provider() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let (origin, asked) = provider().await?;
    let config = PlatformConfig::default();
    let guid = Uuid::new_v4();
    let saved_teams = Uuid::new_v4();
    let teams = json!({ "tenantId": guid, "clientId": guid, "organizerUserId": guid, "lobbyBypass": "everyone" });
    let secrets = json!({ "clientSecret": "secret" });
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider", "authMethod", "config", "secrets")
           VALUES ($1, 1, $2, 'Teams', 'MicrosoftTeams', 'AppCredentials', $3, $4)"#,
    )
    .bind(saved_teams)
    .bind(project)
    .bind(&teams)
    .bind(encrypt_secret(&secrets.to_string(), &config.encryption_secret))
    .execute(&pool)
    .await?;
    let providers = LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig {
        zoom_token_url: format!("{origin}/oauth/token"),
        zoom_api_base_url: format!("{origin}/v2"),
        microsoft_sign_in_origin: origin.clone(),
        microsoft_graph_origin: origin.clone(),
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".into())],
            ..SsrfPolicy::default()
        },
        ..VideoCallOAuthConfig::default()
    });
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let router = common::router(Arc::new(PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(providers),
        Arc::new(InMemoryHealthProbe::default()),
    )));
    let (project, owner) = (project.to_string(), Uuid::new_v4().to_string());
    let owner = user_headers(&owner, &project);

    let zoom = |host: &str| json!({ "accountId": "acct", "clientId": "client", "hostEmail": host });
    let with = |mut config: Value, name: &str, value: Value| {
        config[name] = value;
        config
    };
    let whole = zoom("incidents@example.com");
    let tenant =
        "Directory (tenant) ID must be a GUID, such as 00000000-0000-0000-0000-000000000000.";
    let no_tenant = with(teams.clone(), "tenantId", json!("not a tenant"));
    for (body, refusal) in [
        (
            json!({ "provider": "MicrosoftTeams", "config": no_tenant, "secrets": secrets }),
            tenant,
        ),
        (
            json!({ "connectionId": saved_teams, "config": no_tenant, "secrets": {} }),
            tenant,
        ),
        (
            json!({ "connectionId": saved_teams, "secrets": { "clientSecret": null } }),
            "Client secret is required for Microsoft Teams.",
        ),
        (
            json!({
                "connectionId": saved_teams,
                "config": with(teams.clone(), "tenantId", json!(Uuid::new_v4())),
                "secrets": { "clientSecret": "" },
            }),
            "Enter the client secret again: a saved client secret is only sent to the address it was entered for.",
        ),
        (
            json!({ "provider": "Zoom", "config": zoom("ops"), "secrets": secrets }),
            "Meeting host must be the email address of a Zoom user, such as incidents@example.com.",
        ),
        (
            json!({ "provider": "Zoom", "config": with(whole.clone(), "color", json!("red")), "secrets": secrets }),
            "Configuration contains an unknown setting \"color\" for Zoom.",
        ),
        (
            json!({ "provider": "Zoom", "config": whole, "secrets": {} }),
            "Client secret is required for Zoom.",
        ),
        (
            json!({}),
            "Provider must be one of Zoom, Google Meet, Microsoft Teams or Meeting link.",
        ),
    ] {
        let answer = send_json(&router, Method::POST, PATH, &owner, &body).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(answer.json()?["message"], refusal, "{body}");
    }
    assert!(asked.lock().is_empty(), "{:?}", asked.lock());

    let body = json!({ "provider": "Zoom", "config": whole, "secrets": secrets });
    let answer = send_json(&router, Method::POST, PATH, &owner, &body).await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    assert_eq!(answer.json()?["joinUrl"], "https://zoom.us/j/987654321");
    assert_eq!(
        *asked.lock(),
        ["/oauth/token", "/v2/users/incidents%40example.com/meetings"]
    );
    pool.close().await;
    Ok(())
}
