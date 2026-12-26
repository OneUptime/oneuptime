//! The server's own keys and tokens, given as files (`VAPID_PRIVATE_KEY_FILE`,
//! `GLOBAL_TWILIO_AUTH_TOKEN_FILE`), and keys for browser push that cannot be used (#17304).

use std::error::Error;
use std::sync::Arc;

use aws_lc_rs::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};
use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::push_support::generate_vapid_key_pair;
use ou_notifications::router::stores::{NotificationDataStore, PgNotificationDataStore};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::UnifiedPushDeviceKeys;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{
    post_json_with_headers, router, FakeProvider, TestAuthFixture, TestResult,
};

fn store_of(pool: &PgPool, env: EnvSource) -> PgNotificationDataStore {
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(executor, PgServiceConfig::default());
    PgNotificationDataStore::new(pool.clone(), Arc::new(service)).with_env(env)
}

/// Sends the server's test push as an administrator, and returns what it was answered.
async fn send_test_push(
    admin: &TestAuthFixture,
    store: PgNotificationDataStore,
) -> Result<Value, Box<dyn Error>> {
    let state = NotificationRouterState {
        data_store: Some(Arc::new(store)),
        webhook_ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        },
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(admin.resolver.clone());
    let headers = admin.master_admin_headers();
    let headers: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let app = router(state);
    let reply = post_json_with_headers(&app, "/server-test/push", &headers, &json!({})).await?;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    Ok(reply.json()?)
}

async fn sending_health(pool: &PgPool) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "serverSendingHealth" -> 'push' FROM "GlobalConfig""#)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_test_push_is_signed_with_a_key_given_as_a_file() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let admin = TestAuthFixture::build()?;
    let push_service = FakeProvider::start(StatusCode::CREATED, "").await?;
    let browser = UnifiedPushDeviceKeys::generate()?;
    let subscription = json!({
        "endpoint": format!("{}/push/abc", push_service.base_url),
        "keys": { "p256dh": browser.p256dh, "auth": browser.auth },
    });
    save_server_telephony(&pool, &json!({})).await?;
    let project_id = Uuid::try_parse(&admin.project_id)?;
    let admin_id = Uuid::try_parse(&admin.master_admin_user_id)?;
    sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', 'acme', 1)"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "email", "slug", "version") VALUES ($1, 'ada@example.com', 'ada', 1)"#)
        .bind(admin_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "UserPush" ("projectId", "userId", "deviceName", "deviceToken", "deviceType", "isVerified", "version")
           VALUES ($1, $2, 'Firefox on Linux', $3, 'web', TRUE, 1)"#,
    )
    .bind(project_id)
    .bind(admin_id)
    .bind(subscription.to_string())
    .execute(&pool)
    .await?;

    let keys = generate_vapid_key_pair()?;
    let public_key = keys.public_key.as_str();
    let folder = tempfile::tempdir()?;
    let file = folder.path().join("vapid-private-key");
    std::fs::write(&file, format!("{}\n", keys.private_key))?;
    let mut env = EnvSource::from_pairs([
        ("VAPID_PUBLIC_KEY", public_key),
        ("VAPID_PRIVATE_KEY_FILE", &file.to_string_lossy()),
    ]);
    env.expand_secret_files()?;
    let answer = send_test_push(&admin, store_of(&pool, env)).await?;
    assert_eq!(answer["result"], "accepted", "{answer}");
    assert_eq!(answer["to"], "Firefox on Linux");
    let push = push_service.single_request()?;
    let signed = push
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("vapid t="))
        .ok_or("the push is not signed")?;
    let (token, key) = signed.split_once(", k=").ok_or("no key")?;
    assert_eq!(key, public_key);
    let (said, signature) = token.rsplit_once('.').ok_or("no signature")?;
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, URL_SAFE_NO_PAD.decode(key)?)
        .verify(said.as_bytes(), &URL_SAFE_NO_PAD.decode(signature)?)?;

    // With keys that cannot be used nothing is sent, and the server's push is no worse for it.
    let before = sending_health(&pool).await?;
    let other = generate_vapid_key_pair()?;
    let why = "Your browsers cannot get a push from this server: ";
    for (env, said) in [
        (
            vec![("VAPID_PUBLIC_KEY", public_key)],
            "it has no VAPID keys. Set VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY, or register a phone with the OneUptime On-Call app.",
        ),
        (
            vec![
                ("VAPID_PUBLIC_KEY", public_key),
                ("VAPID_PRIVATE_KEY", other.private_key.as_str()),
            ],
            "VAPID public key does not match private key",
        ),
    ] {
        let store = store_of(&pool, EnvSource::from_pairs(env));
        let answer = send_test_push(&admin, store).await?;
        assert_eq!(answer["result"], "not-set-up", "{answer}");
        assert_eq!(answer["message"], format!("{why}{said}"));
    }
    assert_eq!(push_service.requests().len(), 1);
    assert_eq!(sending_health(&pool).await?, before);
    assert_eq!(before["status"], "working");
    Ok(())
}

#[tokio::test]
async fn the_servers_twilio_token_is_read_from_its_file() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let folder = tempfile::tempdir()?;
    let file = folder.path().join("twilio-auth-token");
    std::fs::write(&file, "the token in the file\n")?;
    let mut env = EnvSource::from_pairs([
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC1"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+14155550100"),
        ("GLOBAL_TWILIO_AUTH_TOKEN_FILE", &file.to_string_lossy()),
    ]);
    env.expand_secret_files()?;
    let settings = store_of(&pool, env).load_server_telephony_config().await?;
    // What Twilio is asked with, and what its callbacks are checked with.
    let account = settings.twilio.as_ref().ok_or("no account")?;
    assert_eq!(account.auth_token, "the token in the file");
    assert_eq!(settings.twilio_auth_token(), Some("the token in the file"));
    Ok(())
}
