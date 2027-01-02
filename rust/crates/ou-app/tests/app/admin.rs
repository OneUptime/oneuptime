//! The Admin Dashboard's page, refused to whoever is signed in and is not a
//! master admin (Node's `ensureMasterAdminPageAccess`), the session read as
//! Node's `readRequestSession` reads it, from ou-auth's PostgreSQL store.

use std::sync::Arc;

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt;
use ou_auth::crypto_tokens::{JsonWebToken, TokenSigningKey, UserSessionClaims};
use ou_auth::store::{IdentityStore, UserRecord};
use ou_frontend_host::spa::{
    RequestSession, FRONTEND_ENVIRONMENT_CACHE_CONTROL, NOT_A_MASTER_ADMIN_MESSAGE,
};
use serde_json::{json, Value};

use crate::support::{
    admin_access, identity_store, logged, signing_key, unreachable_pool, Services, TestResult,
};

const MEMBER: &str = "6f1b6f7e-0a51-4d3c-9b5e-2f0d1c3a4b01";
const ADMIN: &str = "6f1b6f7e-0a51-4d3c-9b5e-2f0d1c3a4b02";
const BLOCKED: &str = "6f1b6f7e-0a51-4d3c-9b5e-2f0d1c3a4b03";
const NOBODY: &str = "6f1b6f7e-0a51-4d3c-9b5e-2f0d1c3a4b04";
const NO_SESSION: &str = "6f1b6f7e-0a51-4d3c-9b5e-2f0d1c3a4b05";

fn user(id: &str, master_admin: bool, blocked: bool) -> UserRecord {
    UserRecord {
        id: id.to_string(),
        email: format!("{id}@example.com"),
        name: "Someone".to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: String::new(),
        password_salt: None,
        is_password_generated: false,
        is_email_verified: true,
        is_blocked: blocked,
        is_master_admin: master_admin,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    }
}

/// A session token of `user_id`'s session `session_id`, saying whether they
/// are a master admin.
fn token(
    key: &TokenSigningKey,
    user_id: &str,
    session_id: &str,
    master_admin: bool,
) -> TestResult<String> {
    let claims = UserSessionClaims {
        user_id: user_id.to_string(),
        email: format!("{user_id}@example.com"),
        name: "Someone".to_string(),
        timezone: None,
        is_master_admin: master_admin,
        is_global_login: true,
        session_id: session_id.to_string(),
        signed_in_at: None,
        last_active_at: None,
    };
    Ok(JsonWebToken::sign_user_login_token(
        key, &claims, 900, None,
    )?)
}

/// A browser holding `token`, and a cookie that another app on the same domain set in another
/// language.
fn cookie(token: &str) -> TestResult<HeaderMap> {
    let mut headers = HeaderMap::new();
    let value = format!("greeting=Gr\u{fc}\u{df}e; user-token={token}");
    headers.insert("cookie", HeaderValue::from_bytes(value.as_bytes())?);
    Ok(headers)
}

fn bearer(token: &str) -> TestResult<HeaderMap> {
    let mut headers = HeaderMap::new();
    let value = format!("Bearer {token}");
    headers.insert("authorization", HeaderValue::from_str(&value)?);
    Ok(headers)
}

async fn json_of(response: Response) -> TestResult<Value> {
    let body = response.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&body)?)
}

const fn signed(is_master_admin: bool) -> RequestSession {
    RequestSession::Signed { is_master_admin }
}

#[tokio::test]
async fn the_page_is_refused_to_whoever_signed_in_is_not_a_master_admin() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let store = identity_store(pool.clone());
    let access = admin_access(pool);
    let key = signing_key();
    for (id, master_admin, blocked) in [
        (MEMBER, false, false),
        (ADMIN, true, false),
        (BLOCKED, false, true),
    ] {
        store.upsert_user(user(id, master_admin, blocked)).await?;
    }
    let member_session = store.create_session(MEMBER, true, None, None).await?.id;
    let admin_session = store.create_session(ADMIN, true, None, None).await?.id;
    let blocked_session = store.create_session(BLOCKED, true, None, None).await?.id;

    // No session, or a token that does not verify: the page loads, and the
    // app signs in or renews.
    assert_eq!(
        access.read_session(&HeaderMap::new()).await?,
        RequestSession::None
    );
    assert_eq!(
        access.read_session(&cookie("not-a-token")?).await?,
        RequestSession::Invalid
    );
    let elsewhere = TokenSigningKey::from_encryption_secret(Some(concat!("another-", "key")));
    let foreign = token(&elsewhere, MEMBER, &member_session, true)?;
    assert_eq!(
        access.read_session(&cookie(&foreign)?).await?,
        RequestSession::Invalid
    );
    assert!(access.refusal(&HeaderMap::new()).await.is_none());

    // A member: refused, as Node refuses them (NotAuthorizedException, 422),
    // under the environment's cache policy Node set before asking.
    let member = token(&key, MEMBER, &member_session, false)?;
    assert_eq!(access.read_session(&cookie(&member)?).await?, signed(false));
    let refusal = access
        .refusal(&cookie(&member)?)
        .await
        .ok_or("the member is refused")?;
    assert_eq!(refusal.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refusal.headers().get("cache-control"),
        Some(&HeaderValue::from_static(
            FRONTEND_ENVIRONMENT_CACHE_CONTROL
        ))
    );
    assert_eq!(
        json_of(refusal).await?,
        json!({ "message": NOT_A_MASTER_ADMIN_MESSAGE })
    );
    // A token that says master admin is not taken on its word.
    let claimed = token(&key, MEMBER, &member_session, true)?;
    assert_eq!(
        access.read_session(&cookie(&claimed)?).await?,
        signed(false)
    );

    // A master admin, by the bearer header as well as the cookie: served.
    let admin = token(&key, ADMIN, &admin_session, true)?;
    assert_eq!(access.read_session(&bearer(&admin)?).await?, signed(true));
    assert!(access.refusal(&cookie(&admin)?).await.is_none());
    // Once their master admin access is taken away, the session they hold
    // is a member's.
    store.upsert_user(user(ADMIN, false, false)).await?;
    assert_eq!(access.read_session(&cookie(&admin)?).await?, signed(false));
    assert!(access.refusal(&cookie(&admin)?).await.is_some());

    // A session that has ended is none: the page loads.
    store
        .revoke_session(&member_session, Some(MEMBER), None)
        .await?;
    assert_eq!(
        access.read_session(&cookie(&member)?).await?,
        RequestSession::Invalid
    );
    assert!(access.refusal(&cookie(&member)?).await.is_none());
    // So is one that is not there, or that is another person's.
    let missing = token(&key, MEMBER, NO_SESSION, false)?;
    assert_eq!(
        access.read_session(&cookie(&missing)?).await?,
        RequestSession::Invalid
    );
    let borrowed = token(&key, MEMBER, &admin_session, false)?;
    assert_eq!(
        access.read_session(&cookie(&borrowed)?).await?,
        RequestSession::Invalid
    );
    // And the session of an account that is not there.
    let gone = token(&key, NOBODY, NO_SESSION, true)?;
    assert_eq!(
        access.read_session(&cookie(&gone)?).await?,
        RequestSession::Invalid
    );

    // A blocked person's session is what its token says (Node's "blocked").
    let blocked = token(&key, BLOCKED, &blocked_session, false)?;
    assert_eq!(
        access.read_session(&cookie(&blocked)?).await?,
        signed(false)
    );
    let blocked_admin = token(&key, BLOCKED, &blocked_session, true)?;
    assert_eq!(
        access.read_session(&cookie(&blocked_admin)?).await?,
        signed(true)
    );
    Ok(())
}

#[tokio::test]
async fn a_session_that_cannot_be_read_refuses_the_page_with_the_error() -> TestResult {
    logged();
    let access = admin_access(unreachable_pool()?);
    let member = token(&signing_key(), MEMBER, NO_SESSION, false)?;
    let refusal = access
        .refusal(&cookie(&member)?)
        .await
        .ok_or("refused with the error")?;
    assert!(refusal.status().is_server_error());
    assert!(json_of(refusal).await?["message"].is_string());
    // Neither the store nor the key is printed.
    assert_eq!(format!("{access:?}"), "AdminPageAccess { .. }");
    Ok(())
}

#[derive(Debug)]
struct StaticLengths(Result<Option<ou_auth::session_length::SessionLengths>, String>);

#[async_trait::async_trait]
impl ou_auth::session_length::SessionLengthSource for StaticLengths {
    async fn user_session_lengths(
        &self,
    ) -> Result<Option<ou_auth::session_length::SessionLengths>, ou_auth::AuthError> {
        self.0.clone().map_err(ou_auth::AuthError::Internal)
    }
}

#[tokio::test]
async fn admin_page_access_enforces_enterprise_session_lengths() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let store = identity_store(pool.clone());
    store.upsert_user(user(ADMIN, true, false)).await?;
    let session = store.create_session(ADMIN, true, None, None).await?.id;
    let key = signing_key();
    let now_ms = chrono::Utc::now().timestamp_millis();

    let sign_at = |signed_in_at: i64, last_active_at: i64| -> TestResult<String> {
        let claims = UserSessionClaims {
            user_id: ADMIN.into(),
            email: "admin@example.com".into(),
            name: "Admin".into(),
            timezone: None,
            is_master_admin: true,
            is_global_login: true,
            session_id: session.clone(),
            signed_in_at: Some(signed_in_at),
            last_active_at: Some(last_active_at),
        };
        Ok(JsonWebToken::sign_user_login_token(
            &key, &claims, 900, None,
        )?)
    };

    let limits = ou_auth::session_length::SessionLengths {
        standard: ou_auth::session_length::SessionLengthRule {
            length_in_minutes: Some(60),
            idle_timeout_in_minutes: Some(30),
        },
        sso: ou_auth::session_length::SessionLengthRule::default(),
    };
    let access = admin_access(pool.clone())
        .with_session_lengths(Some(Arc::new(StaticLengths(Ok(Some(limits))))));

    // Within both max length (60m) and idle timeout (30m): live master admin.
    let fresh = sign_at(now_ms - 10 * 60_000, now_ms - 5 * 60_000)?;
    assert_eq!(access.read_session(&cookie(&fresh)?).await?, signed(true));

    // Past max length (60m) even though recently active: ended -> Invalid.
    let too_old = sign_at(now_ms - 90 * 60_000, now_ms - 60_000)?;
    assert_eq!(
        access.read_session(&cookie(&too_old)?).await?,
        RequestSession::Invalid
    );

    // Past idle timeout (30m): ended -> Invalid.
    let too_idle = sign_at(now_ms - 45 * 60_000, now_ms - 40 * 60_000)?;
    assert_eq!(
        access.read_session(&cookie(&too_idle)?).await?,
        RequestSession::Invalid
    );

    // Unreadable session lengths fail closed with an error rather than serving the page.
    let broken = admin_access(pool).with_session_lengths(Some(Arc::new(StaticLengths(Err(
        "lengths unavailable".into(),
    )))));
    let refusal = broken
        .refusal(&cookie(&fresh)?)
        .await
        .ok_or("expected fail-closed refusal when session lengths fail")?;
    assert!(refusal.status().is_server_error());
    Ok(())
}
