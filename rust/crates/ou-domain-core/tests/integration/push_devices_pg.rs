//! A person's phones and browsers as their notifications reach them, through the routes the
//! mobile app and the Dashboard register them with (`/user-push/...`), on PostgreSQL.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult};
use super::local_service::LocalService;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use ou_notifications::push_support::deactivate_gone_push_device;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Registers a device for `person` in the scene's project, with what `said` adds to it.
async fn register(scene: &Scene, person: &Person, said: Value) -> TestResult<Value> {
    let mut body = json!({ "projectId": scene.project, "deviceType": "ios" });
    if let (Some(body), Some(said)) = (body.as_object_mut(), said.as_object()) {
        body.extend(said.clone());
    }
    let (status, reply) = scene
        .ask(person, Method::POST, "/api/user-push/register", Some(body))
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    Ok(reply)
}

/// The id a registration answered with.
fn device_of(reply: &Value) -> TestResult<Uuid> {
    Ok(Uuid::parse_str(
        reply["deviceId"].as_str().ok_or("no device was named")?,
    )?)
}

/// What the device's own row says it is called.
async fn name_of(pool: &PgPool, device: Uuid) -> TestResult<Option<String>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "deviceName" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(device)
            .fetch_one(pool)
            .await?,
    )
}

/// Its owner knows a phone or a browser by its name in their list: it is kept from the first
/// registration, through every later one, until another phone takes the device over (#16905).
#[tokio::test]
async fn a_registered_device_is_known_by_its_name() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;

    let first = register(
        &scene,
        &olive,
        json!({ "deviceToken": "ExponentPushToken[phone-a]", "deviceName": "Phone A" }),
    )
    .await?;
    let phone = device_of(&first)?;
    assert_eq!(name_of(&pool, phone).await?.as_deref(), Some("Phone A"));

    // The app registers again whenever it starts. The device keeps the name it has.
    let again = register(
        &scene,
        &olive,
        json!({ "deviceToken": "ExponentPushToken[phone-a]", "deviceName": "Phone A2" }),
    )
    .await?;
    assert_eq!(device_of(&again)?, phone);
    assert_eq!(name_of(&pool, phone).await?.as_deref(), Some("Phone A"));

    // A phone set up from its backup takes it over, under its own name.
    sqlx::query(r#"UPDATE "UserPush" SET "isVerified" = false WHERE "_id" = $1"#)
        .bind(phone)
        .execute(&pool)
        .await?;
    let renewed = register(
        &scene,
        &olive,
        json!({
            "deviceToken": "ExponentPushToken[phone-b]",
            "previousDeviceToken": "ExponentPushToken[phone-a]",
            "deviceName": "Phone B",
        }),
    )
    .await?;
    assert_eq!(device_of(&renewed)?, phone);
    assert_eq!(name_of(&pool, phone).await?.as_deref(), Some("Phone B"));

    // A browser is named as a phone is, and one that says no name is called that.
    let browser = register(
        &scene,
        &olive,
        json!({ "deviceToken": "a subscription", "deviceType": "web", "deviceName": "Firefox" }),
    )
    .await?;
    assert_eq!(
        name_of(&pool, device_of(&browser)?).await?.as_deref(),
        Some("Firefox")
    );
    let unnamed = register(
        &scene,
        &olive,
        json!({ "deviceToken": "ExponentPushToken[phone-c]" }),
    )
    .await?;
    assert_eq!(
        name_of(&pool, device_of(&unnamed)?).await?.as_deref(),
        Some("Unknown Device")
    );

    // A name longer than its column is cut: the phone is registered all the same.
    let long = register(
        &scene,
        &olive,
        json!({ "deviceToken": "ExponentPushToken[phone-d]", "deviceName": "é".repeat(140) }),
    )
    .await?;
    assert_eq!(
        name_of(&pool, device_of(&long)?).await?,
        Some("é".repeat(100))
    );
    Ok(())
}

/// Until now this server kept no names. Such a device takes the one it says when it registers
/// again: a phone does whenever its app starts, a browser when it is registered once more.
#[tokio::test]
async fn a_device_stored_without_a_name_takes_the_one_it_says() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    for (token, kind, name) in [
        ("ExponentPushToken[old-phone]", "android", "Pixel 9"),
        ("an old subscription", "web", "Firefox"),
    ] {
        let said = json!({ "deviceToken": token, "deviceType": kind, "deviceName": name });
        let device = device_of(&register(&scene, &olive, said.clone()).await?)?;
        sqlx::query(r#"UPDATE "UserPush" SET "deviceName" = NULL WHERE "_id" = $1"#)
            .bind(device)
            .execute(&pool)
            .await?;
        let again = register(&scene, &olive, said).await?;
        assert_eq!(device_of(&again)?, device);
        assert_eq!(again["alreadyRegistered"], true);
        assert_eq!(name_of(&pool, device).await?.as_deref(), Some(name));
    }
    Ok(())
}

/// How many of its owner's rules page this device.
async fn rules_of(pool: &PgPool, device: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationRule"
           WHERE "userPushId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(device)
    .fetch_one(pool)
    .await?)
}

async fn is_verified(pool: &PgPool, device: Uuid) -> TestResult<bool> {
    Ok(
        sqlx::query_scalar(r#"SELECT "isVerified" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(device)
            .fetch_one(pool)
            .await?,
    )
}

/// A phone that is registered is paged: its owner has the project's default rules for it from
/// the start, without setting anything up, and has them once.
#[tokio::test]
async fn a_registered_phone_is_paged_by_the_default_rules() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let said = json!({ "deviceToken": "ExponentPushToken[olive]" });
    let phone = device_of(&register(&scene, &olive, said.clone()).await?)?;
    let given = rules_of(&pool, phone).await?;
    assert!(given > 0, "no rule pages the phone");
    register(&scene, &olive, said).await?;
    assert_eq!(rules_of(&pool, phone).await?, given);

    // A device that is verified by hand has them too: one an older server registered had none.
    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "userPushId" = $1"#)
        .bind(phone)
        .execute(&pool)
        .await?;
    for _ in 0..2 {
        let (status, reply) = scene
            .ask(
                &olive,
                Method::POST,
                &format!("/api/user-push/{phone}/verify"),
                None,
            )
            .await?;
        assert_eq!((status, reply), (StatusCode::OK, json!({})));
        assert_eq!(rules_of(&pool, phone).await?, given);
    }
    Ok(())
}

/// A push service may say minutes later that a token is gone. The app has started since, and
/// Expo renewed the token it asked for: what it says is of the phone as it was, and the phone
/// goes on being paged.
#[tokio::test]
async fn a_late_word_about_a_token_does_not_stop_a_phone_that_registered_since() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let token = "ExponentPushToken[olive]";
    let said = json!({ "deviceToken": token, "isCriticalAlertEnabled": true });
    let phone = device_of(&register(&scene, &olive, said.clone()).await?)?;

    let now = || sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()");
    let sent_at = now().fetch_one(&pool).await?;
    // Nothing in the registration is new, and it is written all the same.
    register(&scene, &olive, said).await?;
    assert_eq!(
        deactivate_gone_push_device(&pool, token, Some(sent_at)).await?,
        0
    );
    assert!(is_verified(&pool, phone).await?);

    // One about a push that was sent after it is about the phone as it is.
    let sent_at = now().fetch_one(&pool).await?;
    assert_eq!(
        deactivate_gone_push_device(&pool, token, Some(sent_at)).await?,
        1
    );
    assert!(!is_verified(&pool, phone).await?);
    Ok(())
}

/// A test is what a page would be: the same alarm, as loud, through the same push service. One
/// that did not go out says so, and why.
#[tokio::test]
async fn a_test_notification_goes_out_as_a_page_would() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let relay = LocalService::start().await?;
    std::env::set_var("PUSH_NOTIFICATION_RELAY_URL", relay.url("/send"));
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let token = "ExponentPushToken[olive]";
    let phone = device_of(
        &register(
            &scene,
            &olive,
            json!({
                "deviceToken": token,
                "deviceName": "Olive's iPhone",
                "criticalAlertSound": "siren",
                "criticalAlertVolume": 40
            }),
        )
        .await?,
    )?;
    let uri = format!("/api/user-push/{phone}/test-notification");
    let sent = json!({ "data": [{ "status": "ok", "id": "ticket" }] });
    relay.answer("/send", StatusCode::OK, sent);

    let (status, reply) = scene.ask(&olive, Method::POST, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({
            "success": true,
            "message": "Test notification sent successfully",
            "isCriticalAlert": false
        })
    );
    let asked = relay.take_asked();
    assert_eq!(asked.len(), 1);
    let message = asked[0].json()[0].clone();
    assert_eq!(message["to"], token);
    assert_eq!(message["title"], "Test Notification from OneUptime");
    assert_eq!(message["sound"], "default");
    assert_eq!(message["data"]["url"], "/dashboard");

    // Critical alerts are on: the test rings through silent mode, as a page will.
    let (status, reply) = scene
        .ask(
            &olive,
            Method::POST,
            "/api/user-push/critical-alerts",
            Some(json!({ "deviceToken": token, "isEnabled": true })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let (status, reply) = scene.ask(&olive, Method::POST, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["isCriticalAlert"], true);
    let message = relay.take_asked()[0].json()[0].clone();
    assert_eq!(message["title"], "Test Critical Alert from OneUptime");
    assert_eq!(message["interruptionLevel"], "critical");
    assert_eq!(message["sound"]["critical"], true);
    assert_eq!(message["sound"]["name"], "oneuptime_siren.wav");
    let volume = message["sound"]["volume"].as_f64().unwrap_or_default();
    assert!((volume - 0.4).abs() < 0.001, "{message}");
    let logged: (String, Option<String>, String) = sqlx::query_as(
        r#"SELECT "title", "deviceName", "status" FROM "PushNotificationLog"
           WHERE "projectId" = $1 AND "userId" = $2 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(scene.project)
    .bind(olive.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        logged,
        (
            "Test Critical Alert from OneUptime".to_string(),
            Some("Olive's iPhone".to_string()),
            "Success".to_string()
        )
    );

    // The phone's token is gone: the test says it did not go out, and the next one how the
    // phone comes back.
    relay.answer(
        "/send",
        StatusCode::OK,
        json!({ "data": [{
            "status": "error",
            "message": "The recipient device is not registered with FCM.",
            "details": { "error": "DeviceNotRegistered" }
        }] }),
    );
    let (status, reply) = scene.ask(&olive, Method::POST, &uri, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let said = reply["message"].as_str().unwrap_or_default().to_string();
    assert!(
        said.starts_with("Failed to send test notification: "),
        "{said}"
    );
    assert!(!is_verified(&pool, phone).await?);
    relay.take_asked();
    let (status, reply) = scene.ask(&olive, Method::POST, &uri, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        "This device no longer receives push notifications. Open the mobile app on it to register it again."
    );
    assert!(relay.take_asked().is_empty());
    Ok(())
}
