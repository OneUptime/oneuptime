//! A session ended by a write of its table - a person blocked, a password changed, an account's
//! sessions deleted - ends on every server at once (Node's `UserSessionService`, which announced
//! it through `RealtimeAccessChanges`): the change is announced, and the session's token is
//! refused at its next request while the person's other session goes on.

use async_trait::async_trait;
use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_db_pg::{
    find_table, AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DeleteBy, InteractionProps,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("user-", "session-", "ends-", "secret");

/// Every change the hooks announce, handed on to the API's sign-in checks as the app hands them
/// on (`features.rs` relays the changes to the resolver).
struct Heard {
    changes: Mutex<Vec<AccessChange>>,
    then: Arc<dyn AccessChangeAnnouncer>,
}

#[async_trait]
impl AccessChangeAnnouncer for Heard {
    async fn announce(&self, change: AccessChange) {
        self.changes.lock().push(change.clone());
        self.then.announce(change).await;
    }
}

impl Heard {
    /// The sessions announced as ended since the last ask.
    fn ended(&self) -> Vec<String> {
        std::mem::take(&mut *self.changes.lock())
            .into_iter()
            .filter_map(|change| match change {
                AccessChange::SessionsEnded { session_ids, .. } => session_ids,
                _ => None,
            })
            .flatten()
            .collect()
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

/// What the person's own account answers a request made with `token`.
async fn ask(app: &Router, user: &str, token: &str) -> TestResult<StatusCode> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/user/{user}/get-item"))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(serde_json::to_vec(
            &json!({ "select": { "name": true } }),
        )?))?;
    let response =
        tokio::time::timeout(Duration::from_secs(60), app.clone().oneshot(request)).await??;
    let status = response.status();
    let _ = response.into_body().collect().await?;
    Ok(status)
}

fn only(session: &str) -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), json!(session))])
}

#[tokio::test]
async fn a_session_ended_by_a_write_ends_at_once_everywhere() -> TestResult {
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
    let resolver = Arc::new(PgAuthResolver::with_signing_key(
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
    ));
    let heard = Arc::new(Heard {
        changes: Mutex::default(),
        then: resolver.clone(),
    });
    let relay = AccessChangeRelay::new();
    relay.relay_to(heard.clone());
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_access_changes(relay),
    )?;
    let config = || PgServiceConfig {
        encryption_secret: SECRET.to_string(),
        hooks: hooks.clone(),
        ..PgServiceConfig::default()
    };
    let executor = || Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    // The server's own writes, as a model hook or a job makes them.
    let service = PgService::new(executor(), config());
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: executor(),
        auth_resolver: resolver,
        service_config: config(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let sessions = find_table("UserSession").ok_or("no UserSession table")?;

    // Signed in on three devices.
    let (_here, here_token) = session_of(&pool, &user).await?;
    let (revoked, revoked_token) = session_of(&pool, &user).await?;
    let (deleted, deleted_token) = session_of(&pool, &user).await?;
    for token in [&here_token, &revoked_token, &deleted_token] {
        assert_eq!(ask(&app, &user, token).await?, StatusCode::OK);
    }

    // A write that ends nothing says nothing.
    let renamed = Map::from_iter([("deviceName".to_string(), json!("Laptop"))]);
    service
        .update_by(
            sessions,
            UpdateBy::new(only(&revoked), renamed, InteractionProps::root()),
        )
        .await?;
    assert_eq!(heard.ended(), Vec::<String>::new());

    let revocation = Map::from_iter([
        ("isRevoked".to_string(), json!(true)),
        ("revokedReason".to_string(), json!("User blocked")),
    ]);
    service
        .update_by(
            sessions,
            UpdateBy::new(only(&revoked), revocation, InteractionProps::root()),
        )
        .await?;
    assert_eq!(heard.ended(), [revoked]);
    service
        .delete_by(
            sessions,
            DeleteBy::new(only(&deleted), InteractionProps::root()),
        )
        .await?;
    assert_eq!(heard.ended(), [deleted]);

    for token in [&revoked_token, &deleted_token] {
        assert_ne!(ask(&app, &user, token).await?, StatusCode::OK);
    }
    assert_eq!(ask(&app, &user, &here_token).await?, StatusCode::OK);
    Ok(())
}
