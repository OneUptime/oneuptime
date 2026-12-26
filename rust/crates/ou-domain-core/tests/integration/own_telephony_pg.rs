//! What a project's people are told of its texts and calls when they go out through an account of
//! the project's own, with any provider, on a server that has none.

use super::leaving_a_project_pg::{Scene, Server, TestResult, SECRET};
use axum::http::{Method, StatusCode};
use ou_domain_core::CoreDomainState;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

#[tokio::test]
async fn a_project_is_told_what_goes_out_through_its_own_account() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let self_hosted = |state: &mut CoreDomainState| state.config.billing_enabled = false;
    let server = Server {
        own: Some(Box::new(self_hosted)),
        ..Server::default()
    };
    let scene = Scene::start_on(pool.clone(), server).await?;
    let owners = scene.team("ProjectOwner").await?;
    let (olive, _) = scene.person(false, &[owners]).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE, "enableCallNotifications" = TRUE"#,
    )
    .execute(&pool)
    .await?;
    let mut numbers = Vec::new();
    for (kind, table) in [("user-sms", "UserSMS"), ("user-call", "UserCall")] {
        let number = Uuid::new_v4();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "userId", "phone",
                   "isVerified", "verificationCode")
               VALUES ($1, 1, $2, $3, '+14155550123', FALSE, 'the code before')"#
        )))
        .bind(number)
        .bind(scene.project)
        .bind(olive.id)
        .execute(&pool)
        .await?;
        numbers.push((format!("/api/{kind}/verification-status"), number));
    }
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("version", "projectId", "name", "slug",
               "isProjectDefault") VALUES (1, $1, 'Ours', 'ours', TRUE)"#,
    )
    .bind(scene.project)
    .execute(&pool)
    .await?;

    let secret = |secrets: Value| ou_crypto::encrypt(&secrets.to_string(), SECRET);
    let telnyx = json!({ "fromNumber": "+14155550100", "texmlApplicationId": "app-1" });
    let telnyx = ("Telnyx", telnyx, secret(json!({ "apiKey": "a-key" })));
    let sns = (
        "Amazon SNS",
        json!({ "region": "us-east-1", "accessKeyId": "AKIA1" }),
        secret(json!({ "secretAccessKey": "a-key" })),
    );
    let gateway = |settings: Value| ("Gateway", settings, secret(json!({})));
    let failing = json!({ "account": { "failingSince": "2026-12-20T09:00:00.000Z" } });
    // The account, how it did, what goes out now, and what a code may be asked for.
    let cases = [
        (&telnyx, json!({}), [true, true], [true, true]),
        (&telnyx, failing, [false, false], [true, true]),
        (&sns, json!({}), [true, false], [true, false]),
        (
            &gateway(json!({ "url": "https://sms.example.com/send" })),
            json!({}),
            [true, true],
            [true, true],
        ),
        (
            &gateway(json!({})),
            json!({}),
            [false, false],
            [false, false],
        ),
    ];
    for ((provider, settings, secrets), health, goes_out, is_tried) in cases {
        sqlx::query(
            r#"UPDATE "ProjectCallSMSConfig" SET "providerType" = $1, "providerConfig" = $2,
                   "providerSecrets" = $3, "sendingHealth" = $4"#,
        )
        .bind(provider)
        .bind(settings)
        .bind(secrets)
        .bind(&health)
        .execute(&pool)
        .await?;
        let uri = "/api/project-can-send";
        let (status, told) = scene.ask(&olive, Method::GET, uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{provider}: {told}");
        let told = json!([told["sms"], told["call"]]);
        assert_eq!(told, json!(goes_out), "{provider}, {settings}, {health}");
        for ((uri, number), is_tried) in numbers.iter().zip(is_tried) {
            let item = Some(json!({ "itemId": number }));
            let (status, stands) = scene.ask(&olive, Method::POST, uri, item).await?;
            assert_eq!(status, StatusCode::OK, "{provider}: {stands}");
            assert_eq!(
                stands["cannotSendReason"].is_null(),
                is_tried,
                "{provider}, {settings}: {uri}: {stands}"
            );
        }
    }
    Ok(())
}
