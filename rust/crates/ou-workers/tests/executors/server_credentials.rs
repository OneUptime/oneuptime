//! `ServerSending:CheckServerCredentials` (#12949; Node's `ServerCredentialsCheckService`):
//! each of the server's own accounts is asked about when a check of it is due - SMS and calls
//! once, through their shared Twilio account - and what each answer says is written on its
//! channels' entries in `GlobalConfig.serverSendingHealth`, apart from what their sends found.

use crate::fixtures::TestResult;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::credentials_checks::CredentialsCheckTargets;
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::ServerEmailEnvironmentReading;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_workers::executors::platform_jobs::check_due_server_credentials;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const TWILIO_REFUSED: &str = "Twilio error 20003: Twilio did not accept the account's credentials.";

/// What the stand-ins were asked, by path.
type Asked = Arc<Mutex<Vec<String>>>;

/// Stand-ins for Twilio and Telegram, each answering its own paths. A Twilio request saves new
/// Twilio settings first when `save_while_asked` holds a pool, as an admin saving them while a
/// check runs.
async fn providers(
    twilio: (u16, &'static str),
    save_while_asked: Option<PgPool>,
) -> Result<(String, Asked), Box<dyn std::error::Error>> {
    let asked: Asked = Arc::default();
    let kept = Arc::clone(&asked);
    let app = Router::new().fallback(move |request: Request| {
        let kept = Arc::clone(&kept);
        let save_while_asked = save_while_asked.clone();
        async move {
            let path = request.uri().path().to_owned();
            kept.lock().push(path.clone());
            if path.starts_with("/2010-04-01/Accounts/") {
                if let Some(pool) = save_while_asked {
                    let _ = sqlx::query(
                        r#"UPDATE "GlobalConfig" SET "twilioAuthToken" = 'a-new-token' WHERE "_id" = $1"#,
                    )
                    .bind(Uuid::nil())
                    .execute(&pool)
                    .await;
                }
                let (status, body) = twilio;
                (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), body)
            } else {
                (StatusCode::OK, r#"{"ok":true,"result":{"is_bot":true}}"#)
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), asked))
}

fn targets(url: &str) -> CredentialsCheckTargets {
    CredentialsCheckTargets {
        twilio: url.to_owned(),
        telegram: url.to_owned(),
        whatsapp: url.to_owned(),
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The server's Twilio account, for SMS and calls, and its Telegram bot, saved as the Admin
/// Dashboard saves them, with what its sends found so far.
async fn seed(pool: &PgPool, health: Value) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "twilioAccountSID" = 'AC123', "twilioAuthToken" = 'twilio-secret',
               "twilioPrimaryPhoneNumber" = '+14155550100',
               "telegramBotToken" = '123456:telegram-secret',
               "serverSendingHealth" = $2
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(health)
    .execute(pool)
    .await?;
    Ok(())
}

async fn health(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let stored: Option<Value> =
        sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig" WHERE "_id" = $1"#)
            .bind(Uuid::nil())
            .fetch_one(pool)
            .await?;
    Ok(stored.unwrap_or(Value::Null))
}

fn twilio_requests(asked: &Asked) -> usize {
    asked
        .lock()
        .iter()
        .filter(|path| path.starts_with("/2010-04-01/Accounts/"))
        .count()
}

#[tokio::test]
async fn due_credentials_are_asked_about_and_kept_apart_from_the_sends() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (url, asked) = providers((401, r#"{"code":20003,"message":"Authenticate"}"#), None).await?;
    seed(
        &pool,
        json!({ "sms": { "status": "working", "lastSucceededAt": "2026-12-01T10:00:00.000Z" } }),
    )
    .await?;
    let env = EnvSource::new();
    let now = Utc::now();

    let checked = check_due_server_credentials(&pool, &env, &targets(&url), None, now).await?;
    assert_eq!(checked, ["Twilio", "Telegram"]);
    // SMS and calls share the Twilio account: one request, and both refused in Twilio's words.
    assert_eq!(twilio_requests(&asked), 1);
    let stored = health(&pool).await?;
    for channel in ["sms", "call"] {
        assert_eq!(stored[channel]["credentialsProblem"], TWILIO_REFUSED);
        assert_eq!(stored[channel]["credentialsFailingSince"], iso(now));
        assert_eq!(stored[channel]["credentialsCheckedAt"], iso(now));
    }
    // A check is never a send: what SMS's sends found is as it was, and Telegram, taken, is
    // still untested.
    assert_eq!(stored["sms"]["lastSucceededAt"], "2026-12-01T10:00:00.000Z");
    assert_eq!(stored["sms"]["status"], "working");
    assert_eq!(
        stored["telegram"],
        json!({ "credentialsCheckedAt": iso(now) })
    );
    // Push has no credentials of the server's, and email is asked about through the server's
    // mail service, which this run has none of.
    assert!(stored.get("push").is_none());
    assert!(stored.get("email").is_none());

    // Five minutes later nothing is due, and no provider is asked.
    let before = asked.lock().len();
    let later = check_due_server_credentials(
        &pool,
        &env,
        &targets(&url),
        None,
        now + Duration::minutes(5),
    )
    .await?;
    assert!(later.is_empty());
    assert_eq!(asked.lock().len(), before);
    // A refusal is asked about again within the hour; credentials taken, within the day.
    let hour = now + Duration::hours(1);
    let checked = check_due_server_credentials(&pool, &env, &targets(&url), None, hour).await?;
    assert_eq!(checked, ["Twilio"]);
    let stored = health(&pool).await?;
    assert_eq!(stored["sms"]["credentialsFailingSince"], iso(now));
    assert_eq!(stored["sms"]["credentialsCheckedAt"], iso(hour));
    let day = now + Duration::hours(23);
    let checked = check_due_server_credentials(&pool, &env, &targets(&url), None, day).await?;
    assert_eq!(checked, ["Twilio", "Telegram"]);
    Ok(())
}

#[tokio::test]
async fn a_check_of_settings_saved_over_while_it_ran_is_not_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (url, asked) = providers((200, r#"{"status":"active"}"#), Some(pool.clone())).await?;
    seed(&pool, json!({})).await?;
    let env = EnvSource::new();

    let checked =
        check_due_server_credentials(&pool, &env, &targets(&url), None, Utc::now()).await?;
    // Twilio was asked about the settings saved over, which says nothing of the new ones.
    assert_eq!(twilio_requests(&asked), 1);
    assert_eq!(checked, ["Telegram"]);
    let stored = health(&pool).await?;
    assert!(stored.get("sms").is_none());
    assert!(stored.get("call").is_none());
    assert!(stored["telegram"]["credentialsCheckedAt"].is_string());
    Ok(())
}

#[tokio::test]
async fn sms_and_calls_through_the_servers_own_gateway_have_no_twilio_account_to_ask_about(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (url, asked) = providers((200, r#"{"status":"active"}"#), None).await?;
    seed(&pool, json!({})).await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "callAndSmsProvider" = 'Gateway', "callAndSmsGatewayUrl" = 'https://sms.acme.test/send'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let checked =
        check_due_server_credentials(&pool, &EnvSource::new(), &targets(&url), None, Utc::now())
            .await?;
    assert_eq!(checked, ["Telegram"]);
    assert_eq!(twilio_requests(&asked), 0);
    Ok(())
}

#[tokio::test]
async fn a_server_with_no_settings_row_asks_nobody() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (url, asked) = providers((200, r#"{"status":"active"}"#), None).await?;
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    let checked =
        check_due_server_credentials(&pool, &EnvSource::new(), &targets(&url), None, Utc::now())
            .await?;
    assert!(checked.is_empty());
    assert!(asked.lock().is_empty());
    Ok(())
}

/// The server's mail service, sending through SendGrid at `sendgrid`, as the server's own.
fn mail_through(pool: &PgPool, sendgrid: &str) -> MailService {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mut transports = ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy::new(false),
    );
    transports.sendgrid_origin = sendgrid.to_owned();
    MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(transports),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://localhost/admin".to_owned(),
    )
}

/// A SendGrid that refuses every API key, keeping what it was asked.
async fn refusing_sendgrid() -> Result<(String, Asked), Box<dyn std::error::Error>> {
    let asked: Asked = Arc::default();
    let kept = Arc::clone(&asked);
    let app = Router::new().fallback(move |request: Request| {
        let kept = Arc::clone(&kept);
        async move {
            kept.lock().push(request.uri().path().to_owned());
            (
                StatusCode::UNAUTHORIZED,
                r#"{"errors":[{"field":null,"message":"The provided authorization grant is invalid, expired, or revoked"}]}"#,
            )
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), asked))
}

#[tokio::test]
async fn the_servers_email_is_asked_about_through_what_it_is_sent_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (sendgrid, asked) = refusing_sendgrid().await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Sendgrid', "sendgridApiKey" = 'SG.sendgrid-secret',
               "sendgridFromEmail" = 'alerts@acme.test', "sendgridFromName" = 'Acme',
               "serverSendingHealth" = $2
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(
        json!({ "email": { "status": "working", "lastSucceededAt": "2026-12-01T10:00:00.000Z" } }),
    )
    .execute(&pool)
    .await?;
    let mail = mail_through(&pool, &sendgrid);
    let now = Utc::now();

    let checked = check_due_server_credentials(
        &pool,
        &EnvSource::new(),
        &targets("http://127.0.0.1:9"),
        Some(&mail),
        now,
    )
    .await?;
    assert_eq!(checked, ["Email"]);
    // SendGrid is asked about the key's own scopes, and nothing is sent.
    assert_eq!(asked.lock().clone(), ["/v3/scopes"]);
    let stored = health(&pool).await?;
    assert_eq!(
        stored["email"]["credentialsProblem"],
        "SendGrid did not accept the API key (HTTP 401): The provided authorization grant is invalid, expired, or revoked"
    );
    assert_eq!(stored["email"]["credentialsFailingSince"], iso(now));
    assert_eq!(
        stored["email"]["lastSucceededAt"],
        "2026-12-01T10:00:00.000Z"
    );

    // Five minutes later the refusal is not due again.
    let later = check_due_server_credentials(
        &pool,
        &EnvSource::new(),
        &targets("http://127.0.0.1:9"),
        Some(&mail),
        now + Duration::minutes(5),
    )
    .await?;
    assert!(later.is_empty());
    assert_eq!(asked.lock().len(), 1);
    Ok(())
}
