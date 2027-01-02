//! A code sent again ("Resend") to a number that somebody added, on PostgreSQL and through an SMS
//! and call gateway of the test's own that refuses it.

use super::leaving_a_project_pg::{Scene, Server, TestResult, SECRET};
use super::local_service::LocalService;
use axum::http::{Method, StatusCode};
use axum::{Json, Router};
use ou_db_pg::{PermissionRefreshRelay, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::saved_telephony::save_server_telephony;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const NUMBER: &str = "+14155550123";
const REFUSED: &str = "Not delivered: the SMS and call gateway answered HTTP 403.";

/// A server that sends its SMS and calls through `gateway`, for projects with each switched on
/// that can pay for them.
async fn sends_through(gateway: &LocalService, pool: &PgPool) -> TestResult {
    sends_to(&gateway.url("/send"), pool).await
}

async fn sends_to(gateway_url: &str, pool: &PgPool) -> TestResult {
    std::env::set_var("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
    let settings = json!({
        "callAndSmsProvider": "Gateway",
        "callAndSmsGatewayUrl": gateway_url,
        "callAndSmsGatewaySecret": ou_crypto::encrypt("a-gateway-secret", SECRET),
    });
    save_server_telephony(pool, &settings).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE,
               "enableCallNotifications" = TRUE, "enableWhatsAppNotifications" = TRUE,
               "smsOrCallCurrentBalanceInUSDCents" = 10000"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_code_that_does_not_go_out_is_not_said_to_be_on_its_way() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let gateway = LocalService::start().await?;
    sends_through(&gateway, &pool).await?;

    for (kind, table, why) in [
        ("user-sms", "UserSMS", REFUSED),
        ("user-call", "UserCall", REFUSED),
        (
            "user-incoming-call-number",
            "UserIncomingCallNumber",
            REFUSED,
        ),
        (
            "user-whatsapp",
            "UserWhatsApp",
            "WhatsApp is not configured.",
        ),
    ] {
        gateway.answer("/send", StatusCode::FORBIDDEN, json!({}));
        let number = Uuid::new_v4();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "userId", "phone", "isVerified",
                   "verificationCode", "verificationCodeExpiresAt", "verificationCodeSentAt")
               VALUES ($1, 1, $2, $3, $4, FALSE, 'the code before',
                   now() + interval '13 minutes', now() - interval '2 minutes')"#
        )))
        .bind(number)
        .bind(scene.project)
        .bind(olive.id)
        .bind(NUMBER)
        .execute(&pool)
        .await?;
        let ask = |what: &str| {
            let uri = format!("/api/{kind}/{what}");
            let (scene, olive) = (&scene, &olive);
            async move {
                let item = json!({ "itemId": number });
                scene.ask(olive, Method::POST, &uri, Some(item)).await
            }
        };

        let (status, reply) = ask("resend-verification-code").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {reply}");
        let told = format!("The verification code was not sent to {NUMBER}. {why}");
        assert_eq!(reply["message"], told, "{kind}");

        // None waits that nobody can know, and the next one waits as long as after any other.
        let (_, stands) = ask("verification-status").await?;
        assert_eq!(stands["codeState"], "none", "{kind}: {stands}");
        let wait = stands["resendAvailableInSeconds"].as_i64();
        assert!(wait.is_some_and(|wait| wait > 0), "{kind}: {stands}");
        let (status, reply) = ask("resend-verification-code").await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{kind}: {reply}");

        if why != REFUSED {
            continue;
        }
        gateway.answer("/send", StatusCode::OK, json!({}));
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "verificationCodeSentAt" = now() - interval '2 minutes'"#
        )))
        .execute(&pool)
        .await?;
        let (status, stands) = ask("resend-verification-code").await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {stands}");
        assert_eq!(stands["codeState"], "active", "{kind}");
    }
    Ok(())
}

/// A project's own account that fails is still what its codes go out through, and it works again
/// with the one that does.
#[tokio::test]
async fn a_code_goes_out_through_a_projects_own_account_that_failed_before() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let gateway = LocalService::start().await?;
    gateway.answer("/send", StatusCode::OK, json!({}));
    std::env::set_var("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE"#)
        .execute(&pool)
        .await?;
    let refused = json!({ "account": {
        "failingSince": "2026-12-20T09:00:00.000Z", "lastFailedAt": "2026-12-24T09:00:00.000Z",
        "lastFailure": "Not delivered: the SMS and call gateway answered HTTP 401.",
    } });
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("version", "projectId", "name", "slug",
               "providerType", "providerConfig", "providerSecrets", "isProjectDefault",
               "sendingHealth", "failingNoticeSentToOwners")
           VALUES (1, $1, 'Gateway', 'gateway', 'Gateway', $2, $3, TRUE, $4, TRUE)"#,
    )
    .bind(scene.project)
    .bind(json!({ "url": gateway.url("/send") }))
    .bind(ou_crypto::encrypt(
        r#"{"secret":"a-gateway-secret"}"#,
        SECRET,
    ))
    .bind(refused)
    .execute(&pool)
    .await?;
    let number = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified",
               "verificationCode") VALUES ($1, 1, $2, $3, $4, FALSE, 'the code before')"#,
    )
    .bind(number)
    .bind(scene.project)
    .bind(olive.id)
    .bind(NUMBER)
    .execute(&pool)
    .await?;

    let item = || Some(json!({ "itemId": number }));
    let uri = "/api/user-sms/verification-status";
    let (_, stands) = scene.ask(&olive, Method::POST, uri, item()).await?;
    assert_eq!(stands["cannotSendReason"], Value::Null, "{stands}");
    let uri = "/api/user-sms/resend-verification-code";
    let (status, stands) = scene.ask(&olive, Method::POST, uri, item()).await?;
    assert_eq!(status, StatusCode::OK, "{stands}");
    assert_eq!(stands["codeState"], "active", "{stands}");

    let (health, is_told): (Value, bool) = sqlx::query_as(
        r#"SELECT "sendingHealth", "failingNoticeSentToOwners" FROM "ProjectCallSMSConfig""#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(health["account"].get("failingSince").is_none(), "{health}");
    assert!(health["sms"]["lastSucceededAt"].is_string(), "{health}");
    assert!(!is_told);
    Ok(())
}

/// An administrator writes a new number for somebody: the old one is paged until the new one was
/// sent its code. So it is when they save the old one again, whose next code waits as long as
/// after one that went out.
#[tokio::test]
async fn a_number_stays_when_the_code_for_a_new_one_does_not_go_out() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let owners = scene.team("ProjectOwner").await?;
    let members = scene.team("ProjectMember").await?;
    let (ada, _) = scene.person(false, &[owners]).await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let gateway = LocalService::start().await?;
    sends_through(&gateway, &pool).await?;
    gateway.answer("/send", StatusCode::FORBIDDEN, json!({}));
    let number = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified",
               "verificationCode") VALUES ($1, 1, $2, $3, $4, TRUE, 'used up')"#,
    )
    .bind(number)
    .bind(scene.project)
    .bind(olive.id)
    .bind(NUMBER)
    .execute(&pool)
    .await?;

    let user = olive.id;
    let uri = format!("/api/user-notification-method-admin/user/{user}/SMS/{number}");
    let new = "+14155550177";
    let save = |number: &str| {
        let body = json!({ "value": number });
        scene.ask(&ada, Method::PUT, &uri, Some(body))
    };
    let read = || {
        sqlx::query_as::<_, (String, bool)>(r#"SELECT "phone", "isVerified" FROM "UserSMS""#)
            .fetch_one(&pool)
    };
    for number in [new, NUMBER] {
        let (status, reply) = save(number).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        let told = format!("The verification code was not sent to {number}. {REFUSED}");
        assert_eq!(reply["message"], told);
        assert_eq!(read().await?, (NUMBER.to_string(), true));
    }

    gateway.answer("/send", StatusCode::OK, json!({}));
    let (status, reply) = save(NUMBER).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{reply}");
    assert_eq!(read().await?, (NUMBER.to_string(), true));
    let (status, reply) = save(new).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(read().await?, (new.to_string(), false));
    Ok(())
}

/// A gateway that refuses every message, and first does to the database what somebody else does
/// while a code is on its way.
struct RefusingGateway {
    url: String,
    meanwhile: Arc<Mutex<&'static str>>,
}

impl RefusingGateway {
    async fn start(pool: &PgPool) -> TestResult<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/send", listener.local_addr()?);
        let meanwhile = Arc::new(Mutex::new("SELECT 1"));
        let (pool, does) = (pool.clone(), Arc::clone(&meanwhile));
        let app = Router::new().fallback(move || {
            let (pool, sql) = (pool.clone(), *does.lock());
            async move {
                let status = match sqlx::query(sql).execute(&pool).await {
                    Ok(_) => StatusCode::FORBIDDEN,
                    Err(_) => StatusCode::OK,
                };
                (status, Json(json!({})))
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { url, meanwhile })
    }

    fn does_meanwhile(&self, sql: &'static str) {
        *self.meanwhile.lock() = sql;
    }
}

/// A number of `person`'s that waits for its code, which it was sent two minutes ago.
async fn waiting_number(pool: &PgPool, project: Uuid, person: Uuid) -> TestResult<Uuid> {
    let number = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified",
               "verificationCode", "verificationCodeExpiresAt", "verificationFailedAttempts",
               "verificationCodeSentAt")
           VALUES ($1, 1, $2, $3, $4, FALSE, 'the code before',
               date_trunc('second', now()) + interval '13 minutes', 2,
               date_trunc('second', now()) - interval '2 minutes')"#,
    )
    .bind(number)
    .bind(project)
    .bind(person)
    .bind(NUMBER)
    .execute(pool)
    .await?;
    Ok(number)
}

/// What the numbers for SMS say, without what every write changes.
async fn numbers(pool: &PgPool) -> TestResult<Vec<Value>> {
    let rows = sqlx::query_scalar::<_, Value>(
        r#"SELECT to_jsonb(n) - 'version' - 'updatedAt' FROM "UserSMS" n"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// What happened to a number while its code was on the way stays: a deleted one is not there
/// again, and a new one keeps its address.
#[tokio::test]
async fn a_code_that_does_not_go_out_changes_nothing_else_about_its_number() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let gateway = RefusingGateway::start(&pool).await?;
    sends_to(&gateway.url, &pool).await?;
    let uri = "/api/user-sms/resend-verification-code";

    let number = waiting_number(&pool, scene.project, olive.id).await?;
    gateway.does_meanwhile(r#"UPDATE "UserSMS" SET "phone" = '+14155550188'"#);
    let item = json!({ "itemId": number });
    let (status, reply) = scene.ask(&olive, Method::POST, uri, Some(item)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let after = numbers(&pool).await?;
    assert_eq!(after[0]["phone"], "+14155550188");
    assert_eq!(after[0]["verificationCodeExpiresAt"], Value::Null);

    sqlx::query(r#"DELETE FROM "UserSMS""#)
        .execute(&pool)
        .await?;
    let number = waiting_number(&pool, scene.project, olive.id).await?;
    gateway.does_meanwhile(r#"DELETE FROM "UserSMS""#);
    let item = json!({ "itemId": number });
    let (status, reply) = scene.ask(&olive, Method::POST, uri, Some(item)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert!(numbers(&pool).await?.is_empty());
    Ok(())
}

/// A server that writes its records as the app does.
fn with_records(pool: &PgPool) -> Server {
    let records = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    Server {
        records: Some((Arc::new(records), PermissionRefreshRelay::new())),
        ..Server::default()
    }
}

/// An administrator's new number whose code does not go out gives way to the one before, with the
/// code that one waits for. A number that was deleted or changed again meanwhile stays so.
#[tokio::test]
async fn a_new_number_gives_way_to_the_one_before_only_while_it_stands() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), with_records(&pool)).await?;
    let owners = scene.team("ProjectOwner").await?;
    let members = scene.team("ProjectMember").await?;
    let (ada, _) = scene.person(false, &[owners]).await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let gateway = RefusingGateway::start(&pool).await?;
    sends_to(&gateway.url, &pool).await?;
    let user = olive.id;
    let number = waiting_number(&pool, scene.project, user).await?;
    let before = numbers(&pool).await?;
    let uri = format!("/api/user-notification-method-admin/user/{user}/SMS/{number}");
    let change = || {
        let new = json!({ "value": "+14155550177" });
        scene.ask(&ada, Method::PUT, &uri, Some(new))
    };

    let (status, reply) = change().await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(numbers(&pool).await?, before);

    gateway.does_meanwhile(r#"UPDATE "UserSMS" SET "phone" = '+14155550188'"#);
    let (status, reply) = change().await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(numbers(&pool).await?[0]["phone"], "+14155550188");

    gateway.does_meanwhile(r#"DELETE FROM "UserSMS""#);
    let (status, reply) = change().await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert!(numbers(&pool).await?.is_empty());
    Ok(())
}
