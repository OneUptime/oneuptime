//! The tests a person sends to their own chat account and webhook from User Settings, to a
//! chat tool and an endpoint of the test's own, on PostgreSQL: what each is sent, and what its
//! person is told of it. A test that did not arrive is never answered as one that was sent.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult, SECRET};
use super::local_service::LocalService;
use axum::http::{Method, StatusCode};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Lets the server send to the test's own services, which listen on this machine alone.
fn allow_this_machine() {
    std::env::set_var("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
}

/// Asks `uri` for a test of the method `item`.
async fn test(scene: &Scene, person: &Person, uri: &str, item: Uuid) -> TestResult<Value> {
    let (status, reply) = scene
        .ask(person, Method::POST, uri, Some(json!({ "itemId": item })))
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    Ok(reply)
}

/// Gives `person` a chat account in `table` that is proved to be theirs, or is not.
async fn chat_account(
    scene: &Scene,
    person: &Person,
    (table, column): (&str, &str),
    account: Option<&str>,
    is_verified: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "userId", "{column}",
               "isVerified") VALUES ($1, 1, $2, $3, $4, $5)"#
    )))
    .bind(id)
    .bind(scene.project)
    .bind(person.id)
    .bind(account)
    .bind(is_verified)
    .execute(&scene.pool)
    .await?;
    Ok(id)
}

/// The project is connected to a Mattermost server at `address`.
async fn connect_mattermost(pool: &PgPool, project: Uuid, address: &str) -> TestResult {
    let connection = json!({
        "serverUrl": address,
        "accessToken": "a-bot-token",
        "teamId": "the-team",
        "botUserId": "the-bot"
    });
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "workspaceType",
               "authToken", "workspaceProjectId", "miscData")
           VALUES ($1, 1, $2, 'Mattermost', $3, 'the-team', '{}')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ou_crypto::encrypt(&connection.to_string(), SECRET))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_mattermost_test_reaches_the_persons_own_account() -> TestResult {
    allow_this_machine();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let table = ("UserMattermost", "mattermostUserId");
    let uri = "/api/user-mattermost/test";
    let account = chat_account(&scene, &olive, table, Some("olive-in-mattermost"), true).await?;

    // Before the project is connected there is nothing to send it through.
    let reply = test(&scene, &olive, uri, account).await?;
    assert_eq!(reply["ok"], false);
    assert_ne!(reply["statusMessage"].as_str().unwrap_or_default(), "");

    let mattermost = LocalService::start().await?;
    connect_mattermost(&pool, scene.project, &mattermost.url("")).await?;
    let direct = "/api/v4/channels/direct";
    let posts = "/api/v4/posts";
    mattermost.answer(direct, StatusCode::CREATED, json!({ "id": "the-channel" }));
    mattermost.answer(posts, StatusCode::CREATED, json!({ "id": "the-post" }));
    assert_eq!(
        test(&scene, &olive, uri, account).await?,
        json!({
            "ok": true,
            "statusMessage": "Test message sent. Check your Mattermost direct messages."
        })
    );
    let asked = mattermost.take_asked();
    assert_eq!(asked[0].path, direct);
    assert_eq!(asked[0].json(), json!(["the-bot", "olive-in-mattermost"]));
    assert_eq!(asked[1].path, posts);
    let post = asked[1].json();
    assert_eq!(post["channel_id"], "the-channel");
    assert!(post["message"]
        .as_str()
        .is_some_and(|said| said.contains("This is a OneUptime test notification.")));

    mattermost.answer(posts, StatusCode::FORBIDDEN, json!({ "message": "No." }));
    let reply = test(&scene, &olive, uri, account).await?;
    assert_eq!(reply["ok"], false);
    assert_ne!(reply["statusMessage"].as_str().unwrap_or_default(), "");
    mattermost.take_asked();

    // Two accounts nothing is sent to: one nobody proved is Olive's, and one that is only a
    // name, which somebody else may have taken since.
    for (account, is_verified) in [(Some("somebody-else"), false), (None, true)] {
        let unproved = chat_account(&scene, &olive, table, account, is_verified).await?;
        let (status, reply) = scene
            .ask(
                &olive,
                Method::POST,
                uri,
                Some(json!({ "itemId": unproved })),
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            reply["message"],
            "This Mattermost account is not verified. Please remove it and add it again."
        );
    }
    assert!(mattermost.take_asked().is_empty());
    Ok(())
}

/// Slack and Microsoft Teams, in a project that is connected to neither: the test says it was
/// not sent.
#[tokio::test]
async fn a_chat_test_in_a_project_that_is_not_connected_says_it_was_not_sent() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    for (table, uri) in [
        (("UserSlack", "slackUserId"), "/api/user-slack/test"),
        (
            ("UserMicrosoftTeams", "microsoftTeamsUserId"),
            "/api/user-microsoft-teams/test",
        ),
    ] {
        let account = chat_account(&scene, &olive, table, Some("olive-there"), true).await?;
        let reply = test(&scene, &olive, uri, account).await?;
        assert_eq!(reply["ok"], false, "{uri}: {reply}");
        assert_ne!(reply["statusMessage"].as_str().unwrap_or_default(), "");
    }
    Ok(())
}

#[tokio::test]
async fn a_webhook_test_is_a_signed_request_and_says_what_the_endpoint_answered() -> TestResult {
    allow_this_machine();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let endpoint = LocalService::start().await?;
    let webhook = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name",
               "webhookUrl", "secret") VALUES ($1, 1, $2, $3, 'Pager bridge', $4, $5)"#,
    )
    .bind(webhook)
    .bind(scene.project)
    .bind(olive.id)
    .bind(ou_crypto::encrypt(&endpoint.url("/page"), SECRET))
    .bind(ou_crypto::encrypt("sign with this", SECRET))
    .execute(&pool)
    .await?;
    let uri = "/api/user-webhook/test";

    endpoint.answer("/page", StatusCode::ACCEPTED, json!({}));
    assert_eq!(
        test(&scene, &olive, uri, webhook).await?,
        json!({
            "ok": true,
            "responseStatusCode": 202,
            "statusMessage": "Test webhook dispatched. Check the Webhook Logs and your endpoint for the delivered request."
        })
    );
    let asked = endpoint.take_asked();
    assert_eq!(asked.len(), 1);
    let sent = asked[0].json();
    assert_eq!(sent["eventType"], "test");
    assert_eq!(sent["projectId"], json!(scene.project));
    assert_eq!(sent["userId"], json!(olive.id));
    assert_eq!(
        sent["message"],
        "This is a OneUptime test webhook. Your endpoint is reachable."
    );
    assert!(
        chrono::DateTime::parse_from_rfc3339(sent["timestamp"].as_str().unwrap_or_default())
            .is_ok()
    );
    // Signed with the webhook's own secret, as a real page is.
    let signature = asked[0]
        .headers
        .get("x-oneuptime-signature")
        .and_then(|signature| signature.to_str().ok());
    assert!(signature.is_some_and(|signature| !signature.is_empty()));

    endpoint.answer("/page", StatusCode::NOT_FOUND, json!({}));
    assert_eq!(
        test(&scene, &olive, uri, webhook).await?,
        json!({
            "ok": false,
            "responseStatusCode": 404,
            "statusMessage": "Test webhook dispatch failed (status 404). Check the Webhook Logs for details."
        })
    );
    let logged: Vec<(Option<i32>, String)> = sqlx::query_as(
        r#"SELECT "responseStatusCode", "status" FROM "WebhookLog"
           WHERE "projectId" = $1 AND "userId" = $2 ORDER BY "createdAt""#,
    )
    .bind(scene.project)
    .bind(olive.id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        logged,
        [
            (Some(202), "Success".to_string()),
            (Some(404), "Error".to_string())
        ]
    );
    Ok(())
}
