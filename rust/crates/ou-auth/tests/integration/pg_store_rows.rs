//! The rows Node's identity code writes, read by the Rust store, and the
//! rows the Rust store writes, as Node's code reads them (#13896).
//!
//! What Node computes for a row - its password hash, the hash it keeps of a
//! refresh or reset token, the address it keeps - is what Node's own code
//! gave (`PasswordHash.hash`, `HashedString.hashValue` and `Email`'s column
//! transformer, run with `ENCRYPTION_SECRET=probe-secret`). The columns and
//! what Node writes to them are its entities' and services' (`User`,
//! `UserSession` with `UserSessionService.createSession`,
//! `renewSessionWithNewRefreshToken` and `revokeSessionById`, and
//! `EmailVerificationToken`), and what Node reads is the query it reads with
//! (`findActiveSessionByRefreshToken`). The sessions a write ends are
//! announced as `UserSessionService`'s `onUpdateSuccess` announces them.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::joined_and_left::MEMBER_JOINED_JOB;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::{
    ConfirmedEmailChange, EmailVerificationTokenRecord, IdentityStore, OidcProviderConfig,
    PrivateResourceConfig, PrivateResourceKind, PrivateSsoBinding, PrivateSsoMethod,
    PrivateUserLink, PrivateUserRecord, SamlProviderConfig, SessionRenewal, UserRecord,
};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{AccessChange, AccessChangeAnnouncer};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The `ENCRYPTION_SECRET` Node's values below were computed under.
const SECRET: &str = "probe-secret";
const ADA: &str = "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";
const SESSION: &str = "7a2c9d3f-4e5b-4c6d-9e7f-8091a2b3c4d5";
const PASSWORD: &str = "Correct-Horse-Battery-1";
const SALT: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
/// `PasswordHash.hash({ plainValue: PASSWORD, salt: SALT })`.
const NODE_PASSWORD_HASH: &str = concat!(
    "scrypt$N=16384,r=8,p=1$",
    "23eeb75cf16fc457379da14878a8e8ff7b0ae3a92b1edec8cf14ac308e92d13e"
);
/// `HashedString.hashValue(PASSWORD)` with no salt: how a release before
/// salts kept a password, which `PasswordHash.verify` still takes.
const NODE_BARE_HASH: &str = "6523c28715690bf3388fa27747c1be0a9faf41d2f91093001e7401d1c02ff70f";
/// A refresh token, and `HashedString.hashValue` of it: what `UserSession`
/// keeps of it.
const REFRESH_TOKEN: &str = "0f8e2c3a-4b5d-4e6f-8a7b-9c0d1e2f3a4b";
const NODE_REFRESH_HASH: &str = "056aab1f1824319257e17b7bf14dfad2ceddd80f6b2797050314bf82fee5353d";
/// A reset link's token, and what `User.resetPasswordToken` keeps of it.
const RESET_TOKEN: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const NODE_RESET_HASH: &str = "4c732b639a43811f308c16ac5d689666e3c28111c511b14711be57500b38f57f";
const VERIFICATION_TOKEN: &str = "2b3c4d5e-6f7a-4b8c-9d0e-1f2a3b4c5d6e";

fn store(pool: &PgPool) -> PgIdentityStore {
    let config = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, SECRET);
    PgIdentityStore::new(pool.clone(), &config)
}

/// Ada, as Node's sign-up and forgot-password write her: `Email` keeps
/// " Ada@Example.COM " as `ada@example.com`.
async fn node_writes_ada(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "password", "passwordSalt",
           "isEmailVerified", "timezone", "resetPasswordToken", "resetPasswordExpires",
           "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Ada Lovelace', 'ada@example.com', 'ada-lovelace-1x2y3z', $2, $3, true,
           'Europe/London', $4, now() + interval '1 day', 1, 'System', now(), now())"#,
    )
    .bind(Uuid::parse_str(ADA)?)
    .bind(NODE_PASSWORD_HASH)
    .bind(SALT)
    .bind(NODE_RESET_HASH)
    .execute(pool)
    .await?;
    Ok(())
}

/// Node's hashes are the ones the Rust store keeps and looks up.
#[test]
fn tokens_are_hashed_as_node_hashes_them() -> TestResult {
    assert_eq!(hash_link_token(REFRESH_TOKEN, SECRET), NODE_REFRESH_HASH);
    assert_eq!(hash_link_token(RESET_TOKEN, SECRET), NODE_RESET_HASH);
    assert_eq!(
        PasswordHash::hash(PASSWORD, SALT, SECRET)?,
        NODE_PASSWORD_HASH
    );
    Ok(())
}

/// A new password is kept only with the sessions of the old one ended, and the link that sets
/// it is spent only then, once.
#[tokio::test]
async fn a_new_password_is_kept_only_with_the_sessions_ended() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    node_writes_ada(&pool).await?;
    let store = store(&pool);
    store.create_session(ADA, true, None, None).await?;
    store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: VERIFICATION_TOKEN.to_string(),
            user_id: ADA.to_string(),
            email: "ada@example.com".to_string(),
            expires_at: Utc::now() + Duration::days(7),
            created_at: Utc::now(),
        })
        .await?;
    let ada = store.find_user_by_id(ADA).await?.ok_or("no account")?;
    let with_password = |password_hash: &str| UserRecord {
        password_hash: password_hash.to_string(),
        ..ada.clone()
    };
    let kept = || async {
        let account = store.find_user_by_id(ADA).await?.ok_or("no account")?;
        let link = store
            .find_email_verification_token(VERIFICATION_TOKEN)
            .await?;
        let sessions = store.list_user_sessions(ADA).await?.len();
        Ok::<_, Box<dyn std::error::Error>>((account.password_hash, link.is_some(), sessions))
    };
    let link = Some(VERIFICATION_TOKEN);
    let second = with_password("the-second");
    let third = with_password("the-third");

    let no_session_can_end = r#"
        CREATE FUNCTION no_session_ends() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'No session can end.'; END $$;
        CREATE TRIGGER no_session_ends BEFORE UPDATE ON "UserSession"
            FOR EACH ROW EXECUTE FUNCTION no_session_ends();"#;
    sqlx::raw_sql(no_session_can_end).execute(&pool).await?;
    let failed = store.set_password_and_end_sessions(&ada, &second, link);
    assert!(matches!(
        failed.await,
        Err(AuthError::ServiceUnavailable(_))
    ));
    assert_eq!(kept().await?, (ada.password_hash.clone(), true, 1));

    sqlx::raw_sql(r#"DROP TRIGGER no_session_ends ON "UserSession""#)
        .execute(&pool)
        .await?;
    let done = store.set_password_and_end_sessions(&ada, &second, link);
    assert!(done.await?);
    assert_eq!(kept().await?, ("the-second".to_string(), false, 0));
    let again = store.set_password_and_end_sessions(&second, &third, link);
    assert!(!again.await?);
    assert_eq!(kept().await?, ("the-second".to_string(), false, 0));
    Ok(())
}

/// Email that is set up but for a secret nobody can decrypt is not email that was never set up:
/// whether an address can be proved by it is not known. What a provider that is not used any
/// more left behind does not matter.
#[tokio::test]
async fn a_secret_nobody_can_decrypt_is_not_a_server_without_email() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    assert!(!store.can_send_email_publicly().await?);
    assert!(!store.is_email_set_up().await?);
    let set_up = |provider: &'static str, key: String| {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "emailServerType", "sendgridApiKey",
               "sendgridFromEmail", "sendgridFromName", "smtpHost", "smtpPort", "smtpFromEmail",
               "smtpFromName", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'noreply@example.com', 'OneUptime', 'smtp.example.com', 587,
               'noreply@example.com', 'OneUptime', 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "emailServerType" = EXCLUDED."emailServerType",
               "sendgridApiKey" = EXCLUDED."sendgridApiKey",
               "sendgridFromEmail" = EXCLUDED."sendgridFromEmail",
               "sendgridFromName" = EXCLUDED."sendgridFromName",
               "smtpHost" = EXCLUDED."smtpHost", "smtpPort" = EXCLUDED."smtpPort",
               "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
        )
        .bind(Uuid::nil())
        .bind(provider)
        .bind(key)
        .execute(&pool)
    };
    let encrypted = |secret| ou_crypto::encrypt_with_salt("a-key", secret, b"12345678");
    set_up("Sendgrid", encrypted(SECRET)).await?;
    assert!(store.can_send_email_publicly().await?);

    set_up("Sendgrid", encrypted("another-secret")).await?;
    let answer = store.can_send_email_publicly().await;
    assert!(
        matches!(answer, Err(AuthError::ServiceUnavailable(_))),
        "{answer:?}"
    );
    assert!(store.is_email_set_up().await?);
    // No email can be sent, which a page that would send one still says.
    assert!(store.is_email_known_not_set_up().await?);

    set_up("Custom SMTP", encrypted("another-secret")).await?;
    assert!(store.can_send_email_publicly().await?);
    Ok(())
}

/// Once a new address is confirmed, nothing of its waiting is left on the account, and no link
/// that was sent to the old address.
#[tokio::test]
async fn a_confirmed_address_waits_no_more() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    node_writes_ada(&pool).await?;
    sqlx::query(
        r#"UPDATE "User" SET "newUnverifiedTemporaryEmail" = 'ada@new.example.com',
           "newUnverifiedTemporaryEmailExpires" = now() + interval '1 day'"#,
    )
    .execute(&pool)
    .await?;

    let changed = store(&pool)
        .confirm_user_email_change(ADA, "ada@new.example.com")
        .await?;
    assert!(changed.is_some());
    let left = sqlx::query(
        r#"SELECT "email", num_nulls("newUnverifiedTemporaryEmail",
           "newUnverifiedTemporaryEmailExpires", "resetPasswordToken", "resetPasswordExpires")
           FROM "User""#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(left.try_get::<String, _>(0)?, "ada@new.example.com");
    assert_eq!(left.try_get::<i32, _>(1)?, 4);
    Ok(())
}

/// A new password, a change that is cancelled and one to another address each end the change that
/// waits, also in the moment in which its link is opened.
#[tokio::test]
async fn an_address_that_waits_no_more_is_not_confirmed() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    node_writes_ada(&pool).await?;
    let store = store(&pool);
    let waiting = |address: &str| {
        sqlx::AssertSqlSafe(format!(
            r#"UPDATE "User" SET "newUnverifiedTemporaryEmail" = {address},
               "newUnverifiedTemporaryEmailExpires" = now() + interval '1 day'"#
        ))
    };
    for ended_by in ["NULL", "'ada@other.example.com'"] {
        let asked_for = waiting("'ada@new.example.com'");
        sqlx::query(asked_for).execute(&pool).await?;
        let mut ends = pool.begin().await?;
        sqlx::query(waiting(ended_by)).execute(&mut *ends).await?;
        let opened = store.confirm_user_email_change(ADA, "ada@new.example.com");
        let ended = async {
            until_somebody_waits(&mut ends).await?;
            ends.commit().await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (opened, ended) = tokio::join!(opened, ended);
        ended?;
        assert!(opened?.is_none(), "{ended_by}");
        let kept: (String, Option<String>) = sqlx::query_as(
            r#"SELECT "email", quote_literal("newUnverifiedTemporaryEmail") FROM "User""#,
        )
        .fetch_one(&pool)
        .await?;
        let still_waits = (ended_by != "NULL").then(|| ended_by.to_string());
        assert_eq!(kept, ("ada@example.com".to_string(), still_waits));
    }
    Ok(())
}

/// An account, its session and its emailed tokens, as Node writes them, are
/// read by the Rust store: the account signs in with its password, its reset
/// link is found by the hash Node kept, its session renews with the token
/// Node handed out, and its verification link is found.
#[tokio::test]
async fn rows_node_writes_are_read_by_rust() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    node_writes_ada(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "userId", "refreshToken", "refreshTokenExpiresAt",
           "lastActiveAt", "userAgent", "ipAddress", "deviceName", "additionalInfo",
           "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, now() + interval '30 days', now(), 'Mozilla/5.0',
           '203.0.113.7', 'MacBook', $4, 1, 'System', now(), now())"#,
    )
    .bind(Uuid::parse_str(SESSION)?)
    .bind(Uuid::parse_str(ADA)?)
    .bind(NODE_REFRESH_HASH)
    .bind(json!({ "isGlobalLogin": true, "signInMethod": "Password" }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "EmailVerificationToken" ("_id", "userId", "email", "token", "expires",
           "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'ada@example.com', $3, now() + interval '3 days', 1, 'System',
           now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::parse_str(ADA)?)
    .bind(Uuid::parse_str(VERIFICATION_TOKEN)?)
    .execute(&pool)
    .await?;

    let ada = store
        .find_user_by_email(" Ada@Example.COM ")
        .await?
        .ok_or("Node's account is not found by its address")?;
    assert_eq!(
        (ada.id.as_str(), ada.name.as_str(), ada.email.as_str()),
        (ADA, "Ada Lovelace", "ada@example.com")
    );
    assert_eq!(ada.timezone.as_deref(), Some("Europe/London"));
    assert!(ada.is_email_verified && !ada.is_blocked && !ada.is_master_admin);
    assert!(PasswordHash::verify(
        PASSWORD,
        &ada.password_hash,
        ada.password_salt.as_deref(),
        SECRET
    )?);
    let by_reset = store
        .find_user_by_reset_token(&hash_link_token(RESET_TOKEN, SECRET))
        .await?;
    assert_eq!(by_reset.map(|user| user.id).as_deref(), Some(ADA));

    let live = store
        .find_live_session_by_refresh_token(REFRESH_TOKEN)
        .await?
        .ok_or("Node's session is not found by Node's token")?;
    let last_active_at = Utc::now() - Duration::minutes(3);
    let renewal = SessionRenewal {
        last_active_at,
        reports_activity_while_in_use: true,
        user_agent: Some("Probe Browser".to_string()),
        ip_address: None,
        device_name: None,
        device_type: None,
        device_os: None,
        device_browser: None,
    };
    let renewed = store
        .renew_session(&live.id, REFRESH_TOKEN, &renewal)
        .await?
        .ok_or("Node's session does not renew")?;
    assert_eq!(
        (renewed.id.as_str(), renewed.user_id.as_str()),
        (SESSION, ADA)
    );
    assert!(renewed.is_global_login && !renewed.is_revoked);
    assert_eq!(
        renewed.last_active_at.timestamp_micros(),
        last_active_at.timestamp_micros()
    );
    assert_eq!(renewed.user_agent.as_deref(), Some("Probe Browser"));
    // Renewed as `renewSessionWithNewRefreshToken` renews: a new token,
    // kept hashed, live for thirty days from now, by TypeORM's update,
    // with whether its page reports activity kept in its `additionalInfo`.
    let row = sqlx::query(
        r#"SELECT "refreshToken", "refreshTokenExpiresAt", "version", "additionalInfo"
           FROM "UserSession" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(SESSION)?)
    .fetch_one(&pool)
    .await?;
    let kept: String = row.try_get("refreshToken")?;
    assert_eq!(kept, hash_link_token(&renewed.refresh_token, SECRET));
    let expires: chrono::DateTime<Utc> = row.try_get("refreshTokenExpiresAt")?;
    assert!(
        (expires - (Utc::now() + Duration::days(30)))
            .num_minutes()
            .abs()
            < 2
    );
    assert_eq!(row.try_get::<i32, _>("version")?, 2);
    let info: Value = row.try_get("additionalInfo")?;
    assert_eq!(
        info,
        json!({
            "isGlobalLogin": true,
            "signInMethod": "Password",
            "reportsActivityWhileInUse": true,
        })
    );
    // The token Node handed out names the session while the one that replaced it has not been
    // renewed itself, for a day.
    let again = store
        .find_live_session_by_refresh_token(REFRESH_TOKEN)
        .await?;
    assert_eq!(again.map(|session| session.id).as_deref(), Some(SESSION));
    sqlx::query(
        r#"UPDATE "UserSession" SET "updatedAt" = now() - interval '25 hours' WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(SESSION)?)
    .execute(&pool)
    .await?;
    assert!(store
        .find_live_session_by_refresh_token(REFRESH_TOKEN)
        .await?
        .is_none());

    let link = store
        .find_email_verification_token(VERIFICATION_TOKEN)
        .await?
        .ok_or("Node's verification link is not found")?;
    assert_eq!(
        (link.user_id.as_str(), link.email.as_str()),
        (ADA, "ada@example.com")
    );
    assert!(link.expires_at > Utc::now() + Duration::days(2));
    Ok(())
}

/// A name longer than an account takes, such as one an identity provider
/// gives, is refused with what to change, and not as a server that is down.
#[tokio::test]
async fn a_name_too_long_for_an_account_is_refused_as_such() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = store(&pool);
    node_writes_ada(&pool).await?;
    let ada = store
        .find_user_by_id(ADA)
        .await?
        .ok_or("Ada's account is not found")?;
    let named = |name: String| UserRecord {
        name,
        ..ada.clone()
    };
    let new = |name: String| UserRecord {
        id: Uuid::new_v4().to_string(),
        email: "grace@example.com".to_string(),
        ..named(name)
    };
    let too_long = "é".repeat(51);
    let refusal = Some("name length cannot be more than 50 characters".to_string());
    let said = |refused: Option<AuthError>| refused.map(|refused| refused.to_string());
    let made = store.create_user_with_attribution(new(too_long.clone()), None);
    assert_eq!(said(made.await.err()), refusal);
    assert_eq!(
        said(store.upsert_user(new(too_long.clone())).await.err()),
        refusal
    );
    let changed = named(too_long);
    assert_eq!(said(store.update_user(&ada, &changed).await.err()), refusal);

    let fits = "é".repeat(50);
    store.update_user(&ada, &named(fits.clone())).await?;
    let made = store
        .create_user_with_attribution(new(fits.clone()), None)
        .await?;
    for id in [ADA, &made.id] {
        let name = store.find_user_by_id(id).await?.map(|user| user.name);
        assert_eq!(name.as_ref(), Some(&fits));
    }
    Ok(())
}

/// What the Rust store writes is what Node's code reads: an account's
/// columns as `User` keeps them, a session Node's
/// `findActiveSessionByRefreshToken` finds with the token Rust handed out,
/// kept as `createSession` keeps one, its end as `revokeSessionById` keeps
/// it, and a verification link as `EmailVerificationToken` keeps it.
#[tokio::test]
async fn rows_rust_writes_are_read_by_node() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    let ada = store
        .upsert_user(UserRecord {
            id: ADA.to_string(),
            email: "ada@example.com".to_string(),
            name: "Ada Lovelace".to_string(),
            timezone: Some("Europe/London".to_string()),
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: PasswordHash::hash(PASSWORD, SALT, SECRET)?,
            password_salt: Some(SALT.to_string()),
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: Some(hash_link_token(RESET_TOKEN, SECRET)),
            reset_password_expires_at: Some(Utc::now() + Duration::days(1)),
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let row = sqlx::query(
        r#"SELECT "email", "name", "password", "passwordSalt", "isEmailVerified", "timezone",
           "resetPasswordToken", "slug", "version", "createdByActorType"
           FROM "User" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&ada.id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("email")?, "ada@example.com");
    assert_eq!(row.try_get::<String, _>("name")?, "Ada Lovelace");
    assert_eq!(row.try_get::<String, _>("password")?, NODE_PASSWORD_HASH);
    assert_eq!(row.try_get::<String, _>("passwordSalt")?, SALT);
    assert!(row.try_get::<bool, _>("isEmailVerified")?);
    assert_eq!(row.try_get::<String, _>("timezone")?, "Europe/London");
    assert_eq!(
        row.try_get::<String, _>("resetPasswordToken")?,
        NODE_RESET_HASH
    );
    assert!(!row.try_get::<String, _>("slug")?.is_empty());
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert_eq!(row.try_get::<String, _>("createdByActorType")?, "System");

    let session = store
        .create_session(
            ADA,
            false,
            Some("Mozilla/5.0".to_string()),
            Some("203.0.113.7".to_string()),
        )
        .await?;
    // `findActiveSessionByRefreshToken`'s query, with Node's hash of the
    // token Rust handed out.
    let node_finds = || async {
        sqlx::query(
            r#"SELECT "_id", "userId", "refreshTokenExpiresAt", "lastActiveAt", "additionalInfo",
               "userAgent", "ipAddress", "version", "createdByActorType" FROM "UserSession"
               WHERE "refreshToken" = $1 AND "isRevoked" = false AND "deletedAt" IS NULL"#,
        )
        .bind(hash_link_token(&session.refresh_token, SECRET))
        .fetch_optional(&pool)
        .await
    };
    let row = node_finds()
        .await?
        .ok_or("Node does not find Rust's session")?;
    assert_eq!(row.try_get::<Uuid, _>("_id")?.to_string(), session.id);
    assert_eq!(row.try_get::<Uuid, _>("userId")?.to_string(), ADA);
    let expires: chrono::DateTime<Utc> = row.try_get("refreshTokenExpiresAt")?;
    assert!(
        (expires - (Utc::now() + Duration::days(30)))
            .num_minutes()
            .abs()
            < 2
    );
    let last_active: Option<chrono::DateTime<Utc>> = row.try_get("lastActiveAt")?;
    assert!(last_active.is_some());
    // An SSO sign-in, as `isSsoSignIn` reads one.
    let info: Value = row.try_get("additionalInfo")?;
    assert_eq!(info["isGlobalLogin"], json!(false));
    assert_eq!(row.try_get::<String, _>("userAgent")?, "Mozilla/5.0");
    assert_eq!(row.try_get::<String, _>("ipAddress")?, "203.0.113.7");
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert_eq!(row.try_get::<String, _>("createdByActorType")?, "System");

    // Signed out: ended as Node ends a session, and Node finds it no more.
    assert!(store.revoke_session(&session.id, Some(ADA), None).await?);
    assert!(node_finds().await?.is_none());
    let ended = sqlx::query(
        r#"SELECT "isRevoked", "revokedAt", "revokedReason", "version" FROM "UserSession"
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&session.id)?)
    .fetch_one(&pool)
    .await?;
    assert!(ended.try_get::<bool, _>("isRevoked")?);
    let revoked_at: Option<chrono::DateTime<Utc>> = ended.try_get("revokedAt")?;
    assert!(revoked_at.is_some());
    assert_eq!(ended.try_get::<String, _>("revokedReason")?, "User logout");
    assert_eq!(ended.try_get::<i32, _>("version")?, 2);
    // A session already ended is not ended again.
    assert!(!store.revoke_session(&session.id, Some(ADA), None).await?);

    // A reset password ends every session, kept with its reason.
    let other = store.create_session(ADA, true, None, None).await?;
    let ada = store.find_user_by_id(ADA).await?.ok_or("no account")?;
    assert!(
        store
            .set_password_and_end_sessions(&ada, &ada, None)
            .await?
    );
    let reason: String =
        sqlx::query_scalar(r#"SELECT "revokedReason" FROM "UserSession" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&other.id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(reason, "Password reset");

    store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: VERIFICATION_TOKEN.to_string(),
            user_id: ADA.to_string(),
            email: "ada@example.com".to_string(),
            expires_at: Utc::now() + Duration::days(3),
            created_at: Utc::now(),
        })
        .await?;
    let link = sqlx::query(
        r#"SELECT "userId", "email", "expires", "version" FROM "EmailVerificationToken"
           WHERE "token" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::parse_str(VERIFICATION_TOKEN)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(link.try_get::<Uuid, _>("userId")?.to_string(), ADA);
    assert_eq!(link.try_get::<String, _>("email")?, "ada@example.com");
    let expires: chrono::DateTime<Utc> = link.try_get("expires")?;
    assert!(expires > Utc::now() + Duration::days(2));
    assert_eq!(link.try_get::<i32, _>("version")?, 1);
    Ok(())
}

/// The changes announced, in order.
#[derive(Debug, Default)]
struct Announced(Mutex<Vec<AccessChange>>);

impl Announced {
    fn take(&self) -> Vec<AccessChange> {
        std::mem::take(&mut *self.0.lock())
    }
}

#[async_trait]
impl AccessChangeAnnouncer for Announced {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

/// `endSessionsEverywhere`'s change for `sessions`.
fn ended(sessions: &[&str]) -> AccessChange {
    AccessChange::SessionsEnded {
        user_id: None,
        session_ids: Some(sessions.iter().map(|id| id.to_string()).collect()),
    }
}

/// Every write that ends sessions announces the ones it ended, in one change,
/// in the order Node's `updateBy` read them for its `onUpdateSuccess`
/// (`createdAt` newest first, then `_id`), as `endSessionsEverywhere` does;
/// one that ends none says nothing. Ending a session that had ended already
/// (`revokeSessionById`, which reads no `isRevoked`) writes it again, and
/// announces it again.
#[tokio::test]
async fn the_sessions_a_write_ends_are_announced_as_node_announces_them() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    node_writes_ada(&pool).await?;
    // Ada's sessions, oldest first: two signed in in the same second.
    let sessions = [
        ("1a000000-0000-4000-8000-000000000001", 40),
        ("1a000000-0000-4000-8000-000000000003", 30),
        ("1a000000-0000-4000-8000-000000000002", 30),
        ("1a000000-0000-4000-8000-000000000004", 20),
        ("1a000000-0000-4000-8000-000000000005", 10),
    ];
    for (id, minutes_ago) in sessions {
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "userId", "refreshToken",
               "refreshTokenExpiresAt", "lastActiveAt", "version", "createdByActorType",
               "createdAt", "updatedAt")
               VALUES ($1, $2, $3, now() + interval '30 days', now(), 1, 'System',
               date_trunc('second', now()) - make_interval(mins => $4), now())"#,
        )
        .bind(Uuid::parse_str(id)?)
        .bind(Uuid::parse_str(ADA)?)
        .bind(id)
        .bind(minutes_ago)
        .execute(&pool)
        .await?;
    }
    let [(oldest, _), (third, _), (second, _), (fourth, _), (newest, _)] = sessions;
    let announced = Arc::new(Announced::default());
    let store = store(&pool).with_access_changes(announced.clone());

    assert!(store.revoke_session(oldest, Some(ADA), None).await?);
    assert_eq!(announced.take(), [ended(&[oldest])]);
    assert!(!store.revoke_session(oldest, Some(ADA), None).await?);
    assert_eq!(announced.take(), Vec::<AccessChange>::new());

    assert_eq!(store.revoke_other_sessions(ADA, newest, None).await?, 3);
    assert_eq!(announced.take(), [ended(&[fourth, second, third])]);

    let ada = store.find_user_by_id(ADA).await?.ok_or("no account")?;
    let reset = || store.set_password_and_end_sessions(&ada, &ada, None);
    assert!(reset().await?);
    assert_eq!(announced.take(), [ended(&[newest])]);
    assert!(reset().await?);
    assert_eq!(announced.take(), Vec::<AccessChange>::new());

    store
        .end_session(oldest, "Refresh token expired", None)
        .await?;
    assert_eq!(announced.take(), [ended(&[oldest])]);
    let nobody = Uuid::new_v4().to_string();
    store
        .end_session(&nobody, "Refresh token expired", None)
        .await?;
    assert_eq!(announced.take(), Vec::<AccessChange>::new());
    Ok(())
}

/// The job that sends the email `name`.
fn told(name: String) -> JobWithRecord {
    JobWithRecord {
        queue: "Told",
        payload: json!({ "jobName": name }),
        idempotency_key: name,
        held_for: std::time::Duration::ZERO,
    }
}

/// Whoever is told of a change to an account is told of every one, whatever happens to the server
/// next: the job that sends the email is written with the change, or neither is.
#[tokio::test]
async fn the_email_that_tells_of_a_change_is_queued_with_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    node_writes_ada(&pool).await?;
    let bob = r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version")
                 VALUES (gen_random_uuid(), 'Bob', 'bob@example.com', 'bob', 1)"#;
    sqlx::query(bob).execute(&pool).await?;
    let store = store(&pool);
    let ada = store.find_user_by_id(ADA).await?.ok_or("no account")?;

    let password = told("password".to_string());
    store
        .set_password_and_tell(&ada, &ada, Some(&password))
        .await?;

    let left_for = |address: &ConfirmedEmailChange| {
        let (left, now) = (&address.previous_email, &address.user.email);
        Some(told(format!("{left} moved to {now}")))
    };
    let wait_for = |address: &'static str| {
        sqlx::query(
            r#"UPDATE "User" SET "newUnverifiedTemporaryEmail" = $1 WHERE "_id" = $2::uuid"#,
        )
        .bind(address)
        .bind(ADA)
        .execute(&pool)
    };
    // Bob has that address, so nothing changes and nobody is told.
    wait_for("bob@example.com").await?;
    let taken = store.confirm_user_email_change_and_tell(ADA, "bob@example.com", &left_for);
    assert!(taken.await.is_err());
    wait_for("ada@new.example.com").await?;
    let moved = store
        .confirm_user_email_change_and_tell(ADA, "ada@new.example.com", &left_for)
        .await?
        .ok_or("the address was not confirmed")?;
    let kept = store.find_user_by_id(ADA).await?.ok_or("no account")?;
    let (moved, kept) = (
        serde_json::to_value(&moved.user)?,
        serde_json::to_value(&kept)?,
    );
    assert_eq!(moved, kept);

    let codes = ["one", "two", "three"].map(str::to_string);
    store.add_backup_codes(ADA, &codes).await?;
    let used = |left: &usize| Some(told(format!("{left} codes left")));
    for (code, left) in [("one", Some(2)), ("one", None), ("two", Some(1))] {
        let spent = store.spend_backup_code(ADA, code, &used).await?;
        assert_eq!(spent.map(|spent| spent.left), left.map(Some), "{code}");
    }

    let queued: Vec<String> = sqlx::query_scalar(
        r#"SELECT "idempotency_key" FROM "ou_jobs" WHERE "queue" = 'Told' ORDER BY 1"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        queued,
        [
            "1 codes left",
            "2 codes left",
            "ada@example.com moved to ada@new.example.com",
            "password",
        ]
    );
    Ok(())
}

/// What Ada's row holds of her password: its hash, its salt, whether OneUptime
/// generated it, and the row's `version` and `updatedAt`.
type PasswordRow = (Option<String>, Option<String>, bool, i32, DateTime<Utc>);

async fn password_row(pool: &PgPool) -> Result<PasswordRow, Box<dyn std::error::Error>> {
    let row = sqlx::query(
        r#"SELECT "password", "passwordSalt", "isPasswordGenerated", "version", "updatedAt"
           FROM "User" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(ADA)?)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("password")?,
        row.try_get("passwordSalt")?,
        row.try_get("isPasswordGenerated")?,
        row.try_get("version")?,
        row.try_get("updatedAt")?,
    ))
}

/// A password proved under an old hash is stored again as Node's
/// `verifyHashedColumnValue` stores it, with the statement
/// `updateColumnsByIdWithoutHooks` builds for it: the hash and its salt, over
/// only the hash and salt that were proved - null-safe, so a password kept
/// before salts is stored again too - clearing `isPasswordGenerated`
/// (`clearGeneratedPasswordFlagOnPasswordWrite`), and leaving `updatedAt`
/// (`skipUpdateDateColumn`) and `version` as they were.
#[tokio::test]
async fn a_password_is_stored_again_as_node_stores_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Ada, as a release before salts left her, with a password OneUptime
    // generated, last written at `written_at`.
    let written_at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.678Z")?.with_timezone(&Utc);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "password", "isPasswordGenerated",
           "isEmailVerified", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Ada Lovelace', 'ada@example.com', 'ada-lovelace-1x2y3z', $2, true, true,
           3, 'System', $3, $3)"#,
    )
    .bind(Uuid::parse_str(ADA)?)
    .bind(NODE_BARE_HASH)
    .bind(written_at)
    .execute(&pool)
    .await?;
    let store = store(&pool);
    let as_node_left_it = (Some(NODE_BARE_HASH.to_string()), None, true, 3, written_at);

    // Over a hash, or a salt, the row no longer holds: nothing is written.
    store
        .upgrade_password_hash(ADA, NODE_PASSWORD_HASH, None, NODE_PASSWORD_HASH, SALT)
        .await?;
    assert_eq!(password_row(&pool).await?, as_node_left_it);
    store
        .upgrade_password_hash(ADA, NODE_BARE_HASH, Some(SALT), NODE_PASSWORD_HASH, SALT)
        .await?;
    assert_eq!(password_row(&pool).await?, as_node_left_it);

    store
        .upgrade_password_hash(ADA, NODE_BARE_HASH, None, NODE_PASSWORD_HASH, SALT)
        .await?;
    let stored_again = (
        Some(NODE_PASSWORD_HASH.to_string()),
        Some(SALT.to_string()),
        false,
        3,
        written_at,
    );
    assert_eq!(password_row(&pool).await?, stored_again);
    // A second sign-in that read the old hash writes nothing over the new.
    let other_salt = PasswordHash::generate_salt();
    store
        .upgrade_password_hash(
            ADA,
            NODE_BARE_HASH,
            None,
            "scrypt$N=1,r=1,p=1$00",
            &other_salt,
        )
        .await?;
    assert_eq!(password_row(&pool).await?, stored_again);
    Ok(())
}

/// What a private user's row holds of their password: its hash, its salt,
/// and the row's `version` and `updatedAt`.
type PrivatePasswordRow = (Option<String>, Option<String>, i32, DateTime<Utc>);

async fn private_password_row(
    pool: &PgPool,
    table: &str,
    id: Uuid,
) -> Result<PrivatePasswordRow, Box<dyn std::error::Error>> {
    let sql = format!(
        r#"SELECT "password", "passwordSalt", "version", "updatedAt" FROM "{table}"
           WHERE "_id" = $1"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((
        row.try_get("password")?,
        row.try_get("passwordSalt")?,
        row.try_get("version")?,
        row.try_get("updatedAt")?,
    ))
}

/// The three kinds of resources that have private users, and where those are.
const PRIVATE_USERS: [(PrivateResourceKind, &str); 3] = [
    (PrivateResourceKind::StatusPage, "StatusPagePrivateUser"),
    (PrivateResourceKind::Dashboard, "DashboardPrivateUser"),
    (PrivateResourceKind::Form, "FormPrivateUser"),
];

/// A private resource of `kind`, and its id.
async fn private_resource(
    store: &PgIdentityStore,
    kind: PrivateResourceKind,
) -> Result<String, AuthError> {
    let resource = Uuid::new_v4().to_string();
    store
        .seed_private_resource(&PrivateResourceConfig {
            kind,
            resource_id: resource.clone(),
            project_id: resource.clone(),
            require_sign_in: true,
            allow_password_sign_in: true,
            public_url: String::new(),
            name: "Private Page".to_string(),
            allow_magic_link_sign_in: false,
        })
        .await?;
    Ok(resource)
}

/// Somebody who may sign in to `resource`, with the password of [`NODE_BARE_HASH`].
async fn private_user(
    store: &PgIdentityStore,
    kind: PrivateResourceKind,
    resource: &str,
    email: &str,
) -> Result<Uuid, AuthError> {
    let visitor = Uuid::new_v4();
    store
        .upsert_private_user(PrivateUserRecord {
            id: visitor.to_string(),
            kind,
            resource_id: resource.to_string(),
            project_id: resource.to_string(),
            email: email.to_string(),
            password_hash: NODE_BARE_HASH.to_string(),
            password_salt: None,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    Ok(visitor)
}

/// A private user's password is stored again as Node's
/// `verifyHashedColumnValue` stores the password of a status page's, a
/// dashboard's or a form's private user (each `hashSaltColumn:
/// "passwordSalt"`): the same statement, on its own table, which keeps no
/// `isPasswordGenerated`.
#[tokio::test]
async fn a_private_users_password_is_stored_again_as_node_stores_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    let written_at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.678Z")?.with_timezone(&Utc);
    for (kind, table) in PRIVATE_USERS {
        let resource = private_resource(&store, kind).await?;
        let visitor = private_user(&store, kind, &resource, "ada@example.com").await?;
        let sql =
            format!(r#"UPDATE "{table}" SET "version" = 3, "updatedAt" = $2 WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(visitor)
            .bind(written_at)
            .execute(&pool)
            .await?;
        let id = visitor.to_string();
        let as_node_left_it = (Some(NODE_BARE_HASH.to_string()), None, 3, written_at);

        store
            .upgrade_private_user_password_hash(kind, &id, NODE_PASSWORD_HASH, None, "x", SALT)
            .await?;
        assert_eq!(
            private_password_row(&pool, table, visitor).await?,
            as_node_left_it
        );
        store
            .upgrade_private_user_password_hash(
                kind,
                &id,
                NODE_BARE_HASH,
                None,
                NODE_PASSWORD_HASH,
                SALT,
            )
            .await?;
        let stored_again = (
            Some(NODE_PASSWORD_HASH.to_string()),
            Some(SALT.to_string()),
            3,
            written_at,
        );
        assert_eq!(
            private_password_row(&pool, table, visitor).await?,
            stored_again
        );
    }
    Ok(())
}

/// What `table` holds of the private user `id`, but for what every write renews.
async fn reader_row(
    pool: &PgPool,
    table: &str,
    id: Uuid,
) -> Result<Value, Box<dyn std::error::Error>> {
    let sql = format!(
        r#"SELECT to_jsonb(u) - 'version' - 'updatedAt' FROM "{table}" u WHERE "_id" = $1"#
    );
    let row = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(id);
    Ok(row.fetch_one(pool).await?)
}

/// The columns in which `after` differs from `before`, by the alphabet.
fn changed_columns(before: &Value, after: &Value) -> Vec<String> {
    (after.as_object().into_iter().flatten())
        .filter(|(column, value)| before.get(column.as_str()) != Some(value))
        .map(|(column, _)| column.clone())
        .collect()
}

/// Waits until somebody waits for a row the transaction of `held` has written.
async fn until_somebody_waits(held: &mut PgConnection) -> TestResult {
    let sql = r#"SELECT EXISTS (SELECT 1 FROM pg_locks
                 WHERE NOT granted AND "transactionid" = pg_current_xact_id()::xid)"#;
    for _ in 0..500 {
        let waits = sqlx::query_scalar::<_, bool>(sql);
        if waits.fetch_one(&mut *held).await? {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err("nobody waited for the row".into())
}

/// A link made for a private user is written alone: a password somebody sets at that moment
/// stays. Their new password is written with the links it ends and nothing else, one for each
/// link; and nobody is sent a link who was deleted meanwhile.
#[tokio::test]
async fn a_private_users_links_and_new_password_are_written_alone() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    let in_a_day = Utc::now() + Duration::days(1);
    for (kind, table) in PRIVATE_USERS {
        let is_status_page = kind == PrivateResourceKind::StatusPage;
        let resource = private_resource(&store, kind).await?;
        let visitor = private_user(&store, kind, &resource, "ada@example.com").await?;
        let id = visitor.to_string();
        let set = |columns: &str| {
            sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET {columns} WHERE "_id" = '{visitor}'"#
            ))
        };
        if !is_status_page {
            // Invited, and without a password so far.
            let none = set(r#""password" = NULL, "hasPassword" = false"#);
            sqlx::raw_sql(none).execute(&pool).await?;
        }
        let at_first = reader_row(&pool, table, visitor).await?;

        // Only a status page signs its readers in with a link.
        let link = PrivateUserLink::SignIn;
        let asked = store.keep_private_user_link(kind, &id, link, NODE_REFRESH_HASH, in_a_day);
        assert_eq!(asked.await?.is_some(), is_status_page, "{table}");
        let mut written: Vec<&str> = Vec::new();
        if is_status_page {
            written.extend(["magicLinkExpires", "magicLinkToken"]);
        }
        let linked = reader_row(&pool, table, visitor).await?;
        assert_eq!(changed_columns(&at_first, &linked), written, "{table}");

        // A teammate's new password is saved while a reset link is being made.
        let mut teammate = pool.begin().await?;
        let new_password = set(r#""password" = 'the-teammates'"#);
        sqlx::raw_sql(new_password).execute(&mut *teammate).await?;
        let link = PrivateUserLink::ResetPassword;
        let asked = store.keep_private_user_link(kind, &id, link, NODE_RESET_HASH, in_a_day);
        let saved = async {
            until_somebody_waits(&mut teammate).await?;
            teammate.commit().await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (asked, saved) = tokio::join!(asked, saved);
        saved?;
        let read = asked?.ok_or("nobody to send the link to")?;
        assert_eq!(read.password_hash, "the-teammates", "{table}");
        written.extend(["password", "resetPasswordExpires", "resetPasswordToken"]);
        let linked = reader_row(&pool, table, visitor).await?;
        assert_eq!(changed_columns(&at_first, &linked), written, "{table}");

        // The address is corrected before the link is answered.
        let corrected = set(r#""email" = 'ada@example.org'"#);
        sqlx::raw_sql(corrected).execute(&pool).await?;
        let reset = store.reset_private_user_password(&read, NODE_PASSWORD_HASH, SALT);
        let reset = reset.await?.ok_or("the link set no password")?;
        assert_eq!(reset.email, "ada@example.org", "{table}");
        let after = reader_row(&pool, table, visitor).await?;
        let mut written = vec!["email", "password", "passwordSalt"];
        if !is_status_page {
            written.insert(1, "hasPassword");
        }
        assert_eq!(changed_columns(&at_first, &after), written, "{table}");
        let again = store.reset_private_user_password(&read, NODE_BARE_HASH, SALT);
        assert!(again.await?.is_none(), "{table}");
        assert_eq!(reader_row(&pool, table, visitor).await?, after, "{table}");

        let deleted = set(r#""deletedAt" = now()"#);
        sqlx::raw_sql(deleted).execute(&pool).await?;
        let asked = store.keep_private_user_link(kind, &id, link, NODE_RESET_HASH, in_a_day);
        assert!(asked.await?.is_none(), "{table}");
    }
    Ok(())
}

/// A private user's new password is kept only with the sessions of the old one ended, and the
/// link that sets it is spent only then.
#[tokio::test]
async fn a_private_users_new_password_is_kept_only_with_their_sessions_ended() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    let refusal = r#"CREATE FUNCTION no_session_ends() RETURNS trigger LANGUAGE plpgsql
                     AS $$ BEGIN RAISE EXCEPTION 'No session can end.'; END $$"#;
    sqlx::raw_sql(refusal).execute(&pool).await?;
    let in_a_day = Utc::now() + Duration::days(1);
    for (kind, table) in PRIVATE_USERS {
        let resource = private_resource(&store, kind).await?;
        let visitor = private_user(&store, kind, &resource, "ada@example.com").await?;
        let id = visitor.to_string();
        store.create_private_session(kind, &resource, &id).await?;
        let link = PrivateUserLink::ResetPassword;
        let read = store.keep_private_user_link(kind, &id, link, NODE_RESET_HASH, in_a_day);
        let read = read.await?.ok_or("nobody to send the link to")?;
        let kept = || async {
            let live = format!(r#"SELECT count(*) FROM "{table}Session" WHERE NOT "isRevoked""#);
            let live = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(live));
            let live = live.fetch_one(&pool).await?;
            Ok::<_, Box<dyn std::error::Error>>((reader_row(&pool, table, visitor).await?, live))
        };
        let (before, _) = kept().await?;

        let refuse = format!(
            r#"CREATE TRIGGER no_session_ends BEFORE UPDATE ON "{table}Session"
               FOR EACH ROW EXECUTE FUNCTION no_session_ends()"#
        );
        let refuse = sqlx::raw_sql(sqlx::AssertSqlSafe(refuse));
        refuse.execute(&pool).await?;
        let reset = store.reset_private_user_password(&read, NODE_PASSWORD_HASH, SALT);
        assert!(
            matches!(reset.await, Err(AuthError::ServiceUnavailable(_))),
            "{table}"
        );
        assert_eq!(kept().await?, (before, 1), "{table}");

        let allow = format!(r#"DROP TRIGGER no_session_ends ON "{table}Session""#);
        let allow = sqlx::raw_sql(sqlx::AssertSqlSafe(allow));
        allow.execute(&pool).await?;
        let reset = store.reset_private_user_password(&read, NODE_PASSWORD_HASH, SALT);
        assert!(reset.await?.is_some(), "{table}");
        let (after, live) = kept().await?;
        assert_eq!(
            (&after["password"], live),
            (&json!(NODE_PASSWORD_HASH), 0),
            "{table}"
        );
    }
    Ok(())
}

/// The workflows that wait for a page's visitors hear of each one sign-in adds, and of what
/// changed when it writes them again: nothing, when nothing did.
#[tokio::test]
async fn whoever_waits_for_a_visitor_hears_of_those_sign_in_writes() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
    for (kind, table) in [
        (PrivateResourceKind::StatusPage, "StatusPagePrivateUser"),
        (PrivateResourceKind::Dashboard, "DashboardPrivateUser"),
        (PrivateResourceKind::Form, "FormPrivateUser"),
    ] {
        let resource = Uuid::new_v4().to_string();
        store
            .seed_private_resource(&PrivateResourceConfig {
                kind,
                resource_id: resource.clone(),
                project_id: resource.clone(),
                require_sign_in: true,
                allow_password_sign_in: true,
                public_url: String::new(),
                name: "Private Page".to_string(),
                allow_magic_link_sign_in: false,
            })
            .await?;
        let visitor = PrivateUserRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            resource_id: resource.clone(),
            project_id: resource,
            email: "ada@example.com".to_string(),
            password_hash: NODE_BARE_HASH.to_string(),
            password_salt: None,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        };
        let moved = PrivateUserRecord {
            email: "ada@example.org".to_string(),
            ..visitor.clone()
        };
        for written in [&visitor, &moved, &moved] {
            store.upsert_private_user(written.clone()).await?;
        }
        assert_eq!(told.created(table), [visitor.id.as_str()]);
        assert_eq!(
            told.updated(table),
            [(visitor.id, json!({ "email": "ada@example.org" }))]
        );
    }
    Ok(())
}

/// The workflows that wait for a project's members hear of an invitation somebody accepts by
/// signing in through the project's identity provider, and of each team that puts them in.
#[tokio::test]
async fn whoever_waits_for_a_member_hears_of_those_single_sign_on_brings() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    node_writes_ada(&pool).await?;
    let [project, invited_to, put_in, invitation] = [(); 4].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Acme', 'acme');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{invited_to}', 1, '{project}', 'SRE', 'sre'), ('{put_in}', 1, '{project}', 'Support', 'support');
           INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ('{invitation}', 1, '{project}', '{invited_to}', '{ADA}', false)"#
    )))
    .execute(&pool)
    .await?;
    let store = store(&pool);
    let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
    let id = project.to_string();
    for accepted in [1, 0] {
        assert_eq!(
            store.accept_pending_project_invitations(&id, ADA).await?,
            accepted
        );
    }
    let teams = [invited_to, put_in].map(|team| team.to_string());
    for _ in 0..2 {
        store.add_user_to_project_teams(&id, ADA, &teams).await?;
    }
    assert_eq!(
        told.columns_updated("TeamMember"),
        ["hasAcceptedInvitation", "invitationAcceptedAt"]
    );
    assert_eq!(told.updated("TeamMember")[0].0, invitation.to_string());
    let joined: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "TeamMember" WHERE "teamId" = $1"#)
        .bind(put_in)
        .fetch_one(&pool)
        .await?;
    assert_eq!(told.created("TeamMember"), [joined.to_string()]);
    // On-call policies page them from now on: they joined the project, then another team.
    let told_of_policies: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "payload"->'data'->>'membershipId' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = $1 AND "payload"->'data'->>'userId' = $2 ORDER BY "id""#,
    )
    .bind(MEMBER_JOINED_JOB)
    .bind(ADA)
    .fetch_all(&pool)
    .await?;
    assert_eq!(told_of_policies, [None, Some(joined.to_string())]);
    Ok(())
}

/// A provider that signs people in to `resource` by `method`.
async fn provider_of(
    store: &PgIdentityStore,
    method: PrivateSsoMethod,
    resource: &str,
) -> Result<PrivateSsoBinding, AuthError> {
    let id = Uuid::new_v4().to_string();
    let owner_id = Some(resource.to_string());
    match method {
        PrivateSsoMethod::Saml => {
            let provider = SamlProviderConfig {
                id: id.clone(),
                owner_id,
                name: "Example SAML".to_string(),
                description: "Signs people in".to_string(),
                is_enabled: true,
                sign_on_url: "https://idp.example.com/sso".to_string(),
                sign_out_url: None,
                sign_out_of_identity_provider: false,
                issuer_url: "https://idp.example.com".to_string(),
                public_certificate_pem: "certificate".to_string(),
                signature_method: None,
                digest_method: None,
                default_team_ids: Vec::new(),
                disable_sign_up_with_sso: false,
                global_attachments: Vec::new(),
            };
            store.seed_saml_provider(&provider).await?;
        }
        PrivateSsoMethod::Oidc => {
            let provider = OidcProviderConfig {
                id: id.clone(),
                owner_id,
                name: "Example OIDC".to_string(),
                description: "Signs people in".to_string(),
                is_enabled: true,
                discovery_url: "https://idp.example.com/.well-known/openid-configuration"
                    .to_string(),
                issuer_url: "https://idp.example.com".to_string(),
                authorization_endpoint: "https://idp.example.com/authorize".to_string(),
                client_id: "client".to_string(),
                client_secret: "secret".to_string(),
                scopes: "openid email".to_string(),
                email_claim: "email".to_string(),
                default_team_ids: Vec::new(),
                disable_sign_up_with_sso: false,
                global_attachments: Vec::new(),
                sign_out_of_identity_provider: false,
            };
            store.seed_oidc_provider(&provider).await?;
        }
    }
    Ok(PrivateSsoBinding {
        method,
        provider_id: id,
    })
}

/// A private user's sign-in says when they were last there, whatever signed them in and whatever
/// they signed in to: somebody without a password is "Signed up" by that date alone. The sign-in
/// goes on when it cannot be written.
#[tokio::test]
async fn a_private_users_sign_in_says_when_they_were_last_there() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = store(&pool);
    for (kind, table) in PRIVATE_USERS {
        let resource = private_resource(&store, kind).await?;
        let visitor = private_user(&store, kind, &resource, "ada@example.com").await?;
        // Somebody else who may sign in there, and never did.
        private_user(&store, kind, &resource, "grace@example.com").await?;
        let ways = [
            // A password, or the link of an email.
            None,
            Some(provider_of(&store, PrivateSsoMethod::Saml, &resource).await?),
            Some(provider_of(&store, PrivateSsoMethod::Oidc, &resource).await?),
        ];
        for way in ways {
            let named = format!("{table}, {way:?}");
            store
                .create_private_session_with_sso(kind, &resource, &visitor.to_string(), way)
                .await?;
            let sql = format!(
                r#"WITH "were" AS (SELECT "_id" FROM "{table}"
                                   WHERE "lastActive" > now() - interval '1 minute')
                   UPDATE "{table}" u SET "lastActive" = NULL FROM "were"
                   WHERE u."_id" = "were"."_id" RETURNING u."_id""#
            );
            let were: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_all(&pool)
                .await?;
            assert_eq!(were, [visitor], "{named}");
        }
        let refuse = format!(r#"ALTER TABLE "{table}" ADD CHECK ("lastActive" IS NULL)"#);
        sqlx::query(sqlx::AssertSqlSafe(refuse))
            .execute(&pool)
            .await?;
        store
            .create_private_session(kind, &resource, &visitor.to_string())
            .await?;
    }
    Ok(())
}

/// Confirming an authenticator app clears its stored `twoFactorOtpUrl` both when an existing
/// unverified row is updated to `is_verified = true` and when a verified row is saved directly.
#[tokio::test]
async fn confirming_an_authenticator_clears_its_setup_url() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    node_writes_ada(&pool).await?;
    let store = store(&pool);

    let app_id = Uuid::new_v4().to_string();
    let setup_url =
        "otpauth://totp/OneUptime%3Aada%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=OneUptime"
            .to_string();
    store
        .save_totp_authenticator(ou_auth::router::TotpAuthenticatorRecord {
            id: app_id.clone(),
            user_id: ADA.to_string(),
            name: "Authenticator".to_string(),
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            otp_url: setup_url.clone(),
            is_verified: false,
        })
        .await?;

    let before: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "_id" = $1::uuid"#,
    )
    .bind(&app_id)
    .fetch_one(&pool)
    .await?;
    // Kept encrypted, and read as it was given.
    assert!(!before.contains("JBSWY3DPEHPK3PXP"), "{before}");
    let read = store.list_totp_authenticators(ADA).await?;
    let read = read.iter().find(|app| app.id == app_id).ok_or("no app")?;
    assert_eq!(read.otp_url, setup_url);

    // Updating the existing row to verified clears twoFactorOtpUrl even if caller left otp_url set.
    store
        .save_totp_authenticator(ou_auth::router::TotpAuthenticatorRecord {
            id: app_id.clone(),
            user_id: ADA.to_string(),
            name: "Authenticator".to_string(),
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            otp_url: setup_url.clone(),
            is_verified: true,
        })
        .await?;

    let after: (bool, String) = sqlx::query_as(
        r#"SELECT "isVerified", "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "_id" = $1::uuid"#,
    )
    .bind(&app_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after, (true, String::new()));

    // Inserting a verified row directly also stores an empty twoFactorOtpUrl.
    let direct_id = Uuid::new_v4().to_string();
    store
        .save_totp_authenticator(ou_auth::router::TotpAuthenticatorRecord {
            id: direct_id.clone(),
            user_id: ADA.to_string(),
            name: "Second App".to_string(),
            secret: "JBSWY3DPEHPK3PXQ".to_string(),
            otp_url: setup_url,
            is_verified: true,
        })
        .await?;

    let direct_url: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "_id" = $1::uuid"#,
    )
    .bind(&direct_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(direct_url, "");
    Ok(())
}
