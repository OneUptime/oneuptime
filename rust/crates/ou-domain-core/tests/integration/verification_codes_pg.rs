//! A code sent again ("Resend") to a number that somebody added, on PostgreSQL and through an SMS
//! and call gateway of the test's own that refuses it.

use super::leaving_a_project_pg::{Scene, Server, TestResult, SECRET};
use super::local_service::LocalService;
use axum::http::{Method, StatusCode};
use ou_notifications::saved_telephony::save_server_telephony;
use ou_testkit::or_skip;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const NUMBER: &str = "+14155550123";
const REFUSED: &str = "Not delivered: the SMS and call gateway answered HTTP 403.";

/// A server that sends its SMS and calls through `gateway`, for projects with each switched on
/// that can pay for them.
async fn sends_through(gateway: &LocalService, pool: &PgPool) -> TestResult {
    std::env::set_var("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
    let settings = json!({
        "callAndSmsProvider": "Gateway",
        "callAndSmsGatewayUrl": gateway.url("/send"),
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

/// An administrator writes a new number for somebody: the old one is paged until the new one was
/// sent its code.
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
    let change = || scene.ask(&ada, Method::PUT, &uri, Some(json!({ "value": new })));
    let (status, reply) = change().await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let told = format!("The verification code was not sent to {new}. {REFUSED}");
    assert_eq!(reply["message"], told);
    let read = || {
        sqlx::query_as::<_, (String, bool)>(r#"SELECT "phone", "isVerified" FROM "UserSMS""#)
            .fetch_one(&pool)
    };
    assert_eq!(read().await?, (NUMBER.to_string(), true));

    gateway.answer("/send", StatusCode::OK, json!({}));
    let (status, reply) = change().await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(read().await?, (new.to_string(), false));
    Ok(())
}
