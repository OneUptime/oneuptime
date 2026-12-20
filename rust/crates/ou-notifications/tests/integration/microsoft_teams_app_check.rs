//! `MicrosoftTeams:CheckApp` (#14510), against a local fake of Microsoft
//! Entra ID's token endpoint and a real PostgreSQL: the check asks Entra for
//! a Bot Framework token with the settings the server runs with - Node's
//! form, its tenant, its scope - only when one is due, and writes what it
//! learned on `GlobalConfig.microsoftTeamsAppHealth` in Node's shape, keeping
//! what the bot's posts wrote there and leaving `updatedAt` alone.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_notifications::workspace_app_health::{
    check_microsoft_teams_app, read_microsoft_teams_app_health, MicrosoftTeamsAppCheckRun,
    MicrosoftTeamsAppSettings,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TENANT: &str = "11111111-2222-3333-4444-555555555555";

/// A token request: the tenant in its path, and its form's fields.
type TokenRequest = (String, Vec<(String, String)>);

/// What the fake Entra was asked, and what it answers.
#[derive(Default)]
struct FakeEntra {
    /// Each request.
    requests: Mutex<Vec<TokenRequest>>,
    /// The answer: a status and a body; a token when unset.
    answer: Mutex<Option<(StatusCode, Value)>>,
}

async fn token(
    State(fake): State<Arc<FakeEntra>>,
    Path(tenant): Path<String>,
    body: Bytes,
) -> axum::response::Response {
    let form: Vec<(String, String)> = url::form_urlencoded::parse(&body)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    fake.requests.lock().push((tenant, form));
    match fake.answer.lock().clone() {
        Some((status, body)) => (status, Json(body)).into_response(),
        None => Json(json!({
            "token_type": "Bearer",
            "expires_in": 3599,
            "access_token": "eyJ0eXAi.fake.token"
        }))
        .into_response(),
    }
}

async fn start_fake() -> Result<(Arc<FakeEntra>, String), Box<dyn std::error::Error>> {
    let fake = Arc::new(FakeEntra::default());
    let app = Router::new()
        .route("/{tenant}/oauth2/v2.0/token", post(token))
        .with_state(Arc::clone(&fake));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, origin))
}

fn settings(secret: &str) -> MicrosoftTeamsAppSettings {
    MicrosoftTeamsAppSettings::from_lookup(|name| {
        match name {
            "MICROSOFT_TEAMS_APP_CLIENT_ID" => Some("0e5480fd-a9c5-4ad3-9c0b-9f6045318daf"),
            "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => Some(secret),
            "MICROSOFT_TEAMS_APP_TENANT_ID" => Some(TENANT),
            "ENCRYPTION_SECRET" => Some("teams-check-test-key"),
            _ => None,
        }
        .map(str::to_string)
    })
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn global_config(pool: &PgPool, updated_at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $2, 1)
           ON CONFLICT ("_id") DO UPDATE
           SET "updatedAt" = EXCLUDED."updatedAt", "microsoftTeamsAppHealth" = NULL"#,
    )
    .bind(Uuid::nil())
    .bind(updated_at)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn stored(pool: &PgPool) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(read_microsoft_teams_app_health(pool)
        .await?
        .ok_or("an entry is stored")?)
}

#[tokio::test]
async fn a_due_check_asks_entra_as_the_bot_does_and_writes_node_s_entry() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, origin) = start_fake().await?;
    let long_ago = Utc::now() - ChronoDuration::days(30);
    global_config(&pool, long_ago).await?;
    let app = settings("secret-value");
    let now = Utc::now();

    let run = check_microsoft_teams_app(&pool, &app, Some(&origin), || now).await?;
    assert!(matches!(run, MicrosoftTeamsAppCheckRun::Checked(_)));

    let requests = fake.requests.lock().clone();
    assert_eq!(requests.len(), 1);
    let (tenant, form) = &requests[0];
    assert_eq!(tenant, TENANT);
    let field = |name: &str| {
        form.iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(field("grant_type"), Some("client_credentials"));
    assert_eq!(
        field("client_id"),
        Some("0e5480fd-a9c5-4ad3-9c0b-9f6045318daf")
    );
    assert_eq!(field("client_secret"), Some("secret-value"));
    assert_eq!(
        field("scope"),
        Some("https://api.botframework.com/.default")
    );

    let entry = stored(&pool).await?;
    assert_eq!(entry["fingerprint"], json!(app.fingerprint()));
    assert_eq!(
        entry["incomingFingerprint"],
        json!(app.incoming_fingerprint())
    );
    assert_eq!(entry["lastSignedInAt"], json!(iso(now)));
    assert_eq!(entry["lastCheckedAt"], json!(iso(now)));
    assert_eq!(entry["checkProblem"], Value::Null);
    assert_eq!(entry["failingSince"], Value::Null);
    assert_eq!(entry["problem"], Value::Null);
    assert_eq!(entry["incomingRefusedCount"], json!(0));
    let fingerprint = entry["fingerprint"].as_str().unwrap_or_default();
    assert!(!fingerprint.contains("secret-value"));

    // Written alone: no hooks, updatedAt as it was.
    let updated_at: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "updatedAt" FROM "GlobalConfig" WHERE "_id" = $1"#)
            .bind(Uuid::nil())
            .fetch_one(&pool)
            .await?;
    assert_eq!(updated_at.timestamp(), long_ago.timestamp());

    // Checked an hour ago, working: not due again for a day.
    let run = check_microsoft_teams_app(&pool, &app, Some(&origin), || {
        now + ChronoDuration::hours(23)
    })
    .await?;
    assert_eq!(run, MicrosoftTeamsAppCheckRun::NotDue);
    assert_eq!(fake.requests.lock().len(), 1);
    let run = check_microsoft_teams_app(&pool, &app, Some(&origin), || {
        now + ChronoDuration::hours(24)
    })
    .await?;
    assert!(matches!(run, MicrosoftTeamsAppCheckRun::Checked(_)));
    assert_eq!(fake.requests.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_expired_secret_is_written_as_entra_refused_it_and_checked_hourly() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, origin) = start_fake().await?;
    global_config(&pool, Utc::now()).await?;
    let app = settings("expired-secret");
    *fake.answer.lock() = Some((
        StatusCode::UNAUTHORIZED,
        json!({
            "error": "invalid_client",
            "error_description": "AADSTS7000222: The provided client secret keys for app '0e5480fd-a9c5-4ad3-9c0b-9f6045318daf' are expired. Visit the Azure portal to create new keys for your app: https://aka.ms/NewClientSecret, or consider using certificate credentials for added security: https://aka.ms/certCreds. Trace ID: 4d5c Correlation ID: 9a1b Timestamp: 2026-12-16 12:00:00Z",
            "error_codes": [7000222],
            "timestamp": "2026-12-16 12:00:00Z",
            "trace_id": "4d5c",
            "correlation_id": "9a1b",
        }),
    ));
    let now = Utc::now();

    check_microsoft_teams_app(&pool, &app, Some(&origin), || now).await?;
    let entry = stored(&pool).await?;
    assert_eq!(entry["problem"], json!("secret-expired"));
    assert_eq!(entry["errorCode"], json!("AADSTS7000222"));
    assert_eq!(
        entry["errorDescription"],
        json!("AADSTS7000222: The provided client secret keys for app '0e5480fd-a9c5-4ad3-9c0b-9f6045318daf' are expired.")
    );
    assert_eq!(entry["failingSince"], json!(iso(now)));
    assert_eq!(entry["lastFailedAt"], json!(iso(now)));
    assert_eq!(entry["lastSignedInAt"], Value::Null);
    assert_eq!(entry["checkProblem"], Value::Null);

    // While it fails, the check is due again in an hour, not before; the
    // failure keeps its start.
    let later = now + ChronoDuration::minutes(59);
    assert_eq!(
        check_microsoft_teams_app(&pool, &app, Some(&origin), || later).await?,
        MicrosoftTeamsAppCheckRun::NotDue
    );
    let hour = now + ChronoDuration::hours(1);
    check_microsoft_teams_app(&pool, &app, Some(&origin), || hour).await?;
    let entry = stored(&pool).await?;
    assert_eq!(entry["failingSince"], json!(iso(now)));
    assert_eq!(entry["lastFailedAt"], json!(iso(hour)));
    assert_eq!(fake.requests.lock().len(), 2);

    // A new secret is new settings: the refusal of the old one is forgotten,
    // and the check asks at once.
    *fake.answer.lock() = None;
    let renewed = settings("renewed-secret");
    check_microsoft_teams_app(&pool, &renewed, Some(&origin), || later).await?;
    let entry = stored(&pool).await?;
    assert_eq!(entry["fingerprint"], json!(renewed.fingerprint()));
    assert_eq!(entry["problem"], Value::Null);
    assert_eq!(entry["failingSince"], Value::Null);
    assert_eq!(entry["lastSignedInAt"], json!(iso(later)));
    Ok(())
}

#[tokio::test]
async fn a_check_that_gets_no_answer_says_so_and_keeps_the_bot_s_refusal() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    global_config(&pool, Utc::now()).await?;
    let app = settings("secret-value");
    let earlier = Utc::now() - ChronoDuration::days(2);
    // What the bot's posts wrote: the Bot Framework refusing it, and a sign-in two days ago.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "microsoftTeamsAppHealth" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(json!({
            "fingerprint": app.fingerprint(),
            "incomingFingerprint": app.incoming_fingerprint(),
            "lastSignedInAt": iso(earlier),
            "botRefusedSince": iso(earlier),
            "lastBotRefusedAt": iso(earlier),
            "botRefusal": "401 Unauthorized",
        }))
        .execute(&pool)
        .await?;

    // Nothing listens there.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed = format!("http://{}", listener.local_addr()?);
    drop(listener);
    let now = Utc::now();
    check_microsoft_teams_app(&pool, &app, Some(&closed), || now).await?;

    let entry = stored(&pool).await?;
    let problem = entry["checkProblem"].as_str().unwrap_or_default();
    assert!(!problem.is_empty(), "the check says why it could not ask");
    assert_eq!(entry["lastCheckedAt"], json!(iso(now)));
    assert_eq!(
        entry["lastSignedInAt"],
        json!(iso(earlier)),
        "never says it works"
    );
    assert_eq!(
        entry["failingSince"],
        Value::Null,
        "nor that Entra refused it"
    );
    assert_eq!(entry["botRefusal"], json!("401 Unauthorized"));
    assert_eq!(entry["botRefusedSince"], json!(iso(earlier)));
    Ok(())
}

#[tokio::test]
async fn an_app_not_wholly_set_up_is_not_checked() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, origin) = start_fake().await?;
    global_config(&pool, Utc::now()).await?;
    let no_tenant = MicrosoftTeamsAppSettings::from_lookup(|name| {
        match name {
            "MICROSOFT_TEAMS_APP_CLIENT_ID" => Some("0e5480fd-a9c5-4ad3-9c0b-9f6045318daf"),
            "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => Some("secret-value"),
            _ => None,
        }
        .map(str::to_string)
    });
    assert_eq!(
        check_microsoft_teams_app(&pool, &no_tenant, Some(&origin), Utc::now).await?,
        MicrosoftTeamsAppCheckRun::NotSetUp
    );
    assert!(fake.requests.lock().is_empty());
    assert_eq!(read_microsoft_teams_app_health(&pool).await?, None);
    Ok(())
}
