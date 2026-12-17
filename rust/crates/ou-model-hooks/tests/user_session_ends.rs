//! A session a person ends through the API - `DELETE /api/user-session/:id`, or `PUT` with
//! `isRevoked` - ends on every server at once (Node's `UserSessionService`, which announced it
//! through `RealtimeAccessChanges`): the change is announced, and the session's token is refused
//! at its next request while the person's other session goes on.

use async_trait::async_trait;
use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, PgHookRegistry, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("user-", "session-", "ends-", "secret");

/// Every change the hooks announce.
#[derive(Default)]
struct Heard(Mutex<Vec<AccessChange>>);

#[async_trait]
impl AccessChangeAnnouncer for Heard {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

/// A new session of `user`: its id and its token.
async fn session_of(pool: &PgPool, user: &str) -> TestResult<(String, String)> {
    let session = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
        VALUES ($1::uuid, 1, $2::uuid, $1, now() + interval '1 day', false)"#,
    )
    .bind(&session)
    .bind(user)
    .execute(pool)
    .await?;
    let token = sign_session_token(
        SECRET,
        &SessionTokenFields {
            user_id: user.to_string(),
            email: format!("{user}@example.com"),
            name: "Someone".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session.clone(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        chrono::Utc::now().timestamp() - 1,
        900,
    );
    Ok((session, token))
}

async fn ask(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Value,
) -> TestResult<StatusCode> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response =
        tokio::time::timeout(Duration::from_secs(60), app.clone().oneshot(request)).await??;
    let status = response.status();
    let _ = response.into_body().collect().await?;
    Ok(status)
}

#[tokio::test]
async fn a_session_ended_through_the_api_ends_at_once_everywhere() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let user = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
        VALUES ($1::uuid, 1, 'Someone', $1 || '@example.com', $1, false, false)"#,
    )
    .bind(&user)
    .execute(&pool)
    .await?;
    let heard = Arc::new(Heard::default());
    let relay = AccessChangeRelay::new();
    relay.relay_to(heard.clone());
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_access_changes(relay),
    )?;
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            PgAuthSettings {
                encryption_secret: Some(SECRET.to_string()),
                previous_encryption_secret: None,
                billing_enabled: false,
                subscription_plans: Vec::new(),
                mcp_oauth_enabled: false,
                enterprise_edition: false,
            },
            SECRET.to_string(),
        )),
        service_config: PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });

    // Signed in twice: on this device, and on another one they sign out of from here.
    let (_here, here_token) = session_of(&pool, &user).await?;
    let (there, there_token) = session_of(&pool, &user).await?;
    let read = json!({"query": {}, "select": {"_id": true}, "skip": 0, "limit": 10});
    assert_eq!(
        ask(
            &app,
            Method::POST,
            "/api/user-session/get-list",
            &there_token,
            read.clone()
        )
        .await?,
        StatusCode::OK
    );
    let ended = ask(
        &app,
        Method::DELETE,
        &format!("/api/user-session/{there}"),
        &here_token,
        json!({}),
    )
    .await?;
    assert_eq!(ended, StatusCode::OK);
    assert!(
        heard.0.lock().iter().any(|change| matches!(
            change,
            AccessChange::SessionsEnded { session_ids: Some(ids), .. } if ids.iter().any(|id| id.eq_ignore_ascii_case(&there))
        )),
        "{:?}",
        heard.0.lock()
    );
    assert_ne!(
        ask(
            &app,
            Method::POST,
            "/api/user-session/get-list",
            &there_token,
            read.clone()
        )
        .await?,
        StatusCode::OK
    );
    assert_eq!(
        ask(
            &app,
            Method::POST,
            "/api/user-session/get-list",
            &here_token,
            read
        )
        .await?,
        StatusCode::OK
    );
    Ok(())
}
