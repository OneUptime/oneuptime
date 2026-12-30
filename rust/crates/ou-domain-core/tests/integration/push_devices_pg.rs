//! A person's phones and browsers as their notifications reach them, through the routes the
//! mobile app and the Dashboard register them with (`/user-push/...`), on PostgreSQL.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult};
use super::local_service::LocalService;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    ExpoPlatform, ExpoPushClient, ExpoPushTarget, PushDeliveryLevel,
};
use ou_notifications::push_support::deactivate_gone_push_device;
use ou_testkit::or_skip;
use ou_workers::user_notifications::{
    ChannelDispatcher, NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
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

/// A browser's subscription, as it registers with it.
fn subscription(id: &str) -> String {
    json!({
        "endpoint": format!("https://fcm.googleapis.com/fcm/send/{id}"),
        "keys": { "p256dh": "a-public-key", "auth": "a-secret" }
    })
    .to_string()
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
        json!({
            "deviceToken": subscription("firefox"),
            "deviceType": "web",
            "deviceName": "Firefox"
        }),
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
        (&*subscription("firefox"), "web", "Firefox"),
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
    let sent = json!({ "success": true, "receiptId": "receipt" });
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
    let message = asked[0].json();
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
    let message = relay.take_asked()[0].json();
    assert_eq!(message["title"], "Test Critical Alert from OneUptime");
    assert_eq!(message["interruptionLevel"], "critical");
    assert_eq!(message["sound"]["critical"], true);
    assert_eq!(message["sound"]["name"], "oneuptime_siren.wav");
    let volume = message["sound"]["volume"].as_f64().unwrap_or_default();
    assert!((volume - 0.4).abs() < 0.001, "{message}");
    let [title, device, status, _] = last_logged(&pool, scene.project, &olive).await?;
    assert_eq!(title, "Test Critical Alert from OneUptime");
    assert_eq!(device, "Olive's iPhone");
    assert_eq!(status, "Success");

    // The phone's token is gone: the test says it did not go out, and the next one how the
    // phone comes back.
    relay.answer(
        "/send",
        StatusCode::GONE,
        json!({
            "message": "The recipient device is not registered with FCM.",
            "details": { "error": "DeviceNotRegistered" }
        }),
    );
    let (status, reply) = scene.ask(&olive, Method::POST, &uri, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let said = reply["message"].as_str().unwrap_or_default();
    let reason = said
        .strip_prefix("Failed to send test notification: ")
        .ok_or_else(|| said.to_string())?;
    // A test that did not go out is in the project's log too, with the same reason.
    let [title, device, status, logged] = last_logged(&pool, scene.project, &olive).await?;
    assert_eq!(title, "Test Critical Alert from OneUptime");
    assert_eq!(device, "Olive's iPhone");
    assert_eq!((status.as_str(), logged.as_str()), ("Error", reason));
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

/// The last line of the project's push log about `person`: its title, the device, the status and
/// the reason.
async fn last_logged(pool: &PgPool, project: Uuid, person: &Person) -> TestResult<[String; 4]> {
    let (title, device, status, reason) = sqlx::query_as(
        r#"SELECT "title", COALESCE("deviceName", ''), "status"::text, COALESCE("statusMessage", '')
           FROM "PushNotificationLog" WHERE "projectId" = $1 AND "userId" = $2
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project)
    .bind(person.id)
    .fetch_one(pool)
    .await?;
    Ok([title, device, status, reason])
}

/// A push service that says a subscription is gone: what is told and logged of the push says so,
/// with what the service answered and how the device comes back, and the device is not sent to
/// again (#17112).
#[tokio::test]
async fn a_device_whose_subscription_is_gone_is_said_to_need_registering_again() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let service = LocalService::start().await?;
    // The push services of this test are on this machine.
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::default(),
        false,
        "https://oneuptime.example.com",
    )
    .with_web_push_allowlist_enforced(false)
    .with_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });

    for (device_type, answered, reason) in [
        (
            "web",
            StatusCode::GONE,
            "The push service no longer accepts this browser's subscription (HTTP 410): it expired or was revoked. The device is marked as not receiving notifications; register the browser again to receive them.",
        ),
        (
            "unifiedpush",
            StatusCode::NOT_FOUND,
            "The UnifiedPush distributor no longer accepts this device's endpoint (HTTP 404). The device is marked as not receiving notifications; open the mobile app on it to register it again.",
        ),
    ] {
        let path = format!("/{device_type}");
        service.answer(&path, answered, json!({}));
        let token = subscription_at(&service.url(&path));
        let device: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "UserPush" ("version", "projectId", "userId", "deviceToken",
                   "deviceType", "deviceName", "isVerified")
               VALUES (1, $1, $2, $3, $4, $4, true) RETURNING "_id""#,
        )
        .bind(scene.project)
        .bind(olive.id)
        .bind(&token)
        .bind(device_type)
        .fetch_one(&pool)
        .await?;
        let target = ExpoPushTarget {
            to: token,
            title: "Checkout fails".to_string(),
            body: "An incident you own was created.".to_string(),
            url: None,
            level: PushDeliveryLevel::Standard,
            sound_name: None,
            volume: None,
            platform: ExpoPlatform::Android,
            category_id: None,
            data: BTreeMap::new(),
        };
        let about = NotificationAbout {
            project_id: Some(scene.project),
            user_id: Some(olive.id),
            ..NotificationAbout::default()
        };
        let outcome = dispatcher
            .send_push(target, Some(device_type), Some(device_type), &about)
            .await;
        assert_eq!(outcome.status_message, reason);
        assert!(!outcome.sent);
        assert_eq!(service.take_asked().len(), 1);
        assert_eq!(
            last_logged(&pool, scene.project, &olive).await?,
            ["Checkout fails", device_type, "Error", reason]
        );
        assert!(!is_verified(&pool, device).await?);
    }
    Ok(())
}

/// The scene's project and `more` others, all with `person` in them.
async fn projects_of(scene: &Scene, person: &Person, more: usize) -> TestResult<Vec<Uuid>> {
    let mut projects = vec![scene.project];
    for _ in 0..more {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(project)
        .bind(format!("acme-{project}"))
        .execute(&scene.pool)
        .await?;
        joins(&scene.pool, project, person).await?;
        projects.push(project);
    }
    for project in &projects {
        for table in ["IncidentSeverity", "AlertSeverity"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("version", "projectId", "name", "slug", "color", "order")
                   VALUES (1, $1, 'Critical', 'critical', '#dc2626', 1)"#
            )))
            .bind(project)
            .execute(&scene.pool)
            .await?;
        }
    }
    Ok(projects)
}

async fn joins(pool: &PgPool, project: Uuid, person: &Person) -> TestResult {
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'On-Call', $3)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("team-{team}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project)
    .bind(team)
    .bind(person.id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The devices of `person` in `project`, first to last registered: each one's token, and whether
/// it is notified.
async fn devices_in(
    pool: &PgPool,
    project: Uuid,
    person: &Person,
) -> TestResult<Vec<(String, bool)>> {
    Ok(sqlx::query_as(
        r#"SELECT "deviceToken", "isVerified" FROM "UserPush"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt", "_id""#,
    )
    .bind(project)
    .bind(person.id)
    .fetch_all(pool)
    .await?)
}

/// Tells `person` by push that an incident they own in `project` was created, and answers the
/// tokens it was sent to.
async fn tell_owner(
    pool: &PgPool,
    relay: &LocalService,
    project: Uuid,
    person: &Person,
) -> TestResult<Vec<String>> {
    let event = "Send incident created notification when I am the owner of the incident";
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByPush")
           SELECT 1, $1, $2, $3, true WHERE NOT EXISTS (
               SELECT 1 FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2)"#,
    )
    .bind(project)
    .bind(person.id)
    .bind(event)
    .execute(pool)
    .await?;
    let sent = json!({ "data": [{ "status": "ok", "id": "ticket" }] });
    relay.answer("/send", StatusCode::OK, sent);
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::default(),
        false,
        "https://oneuptime.example.com",
    )
    .with_expo_push_client(ExpoPushClient::new(
        relay.url("/send"),
        relay.url("/receipts"),
        Some("an-expo-token".to_string()),
    ));
    let told = UserNotificationService::new(dispatcher)
        .send_user_notification(&SendUserNotificationRequest {
            project_id: project,
            user_id: person.id,
            event_type: event.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope::default(),
            sms_message: String::new(),
            call_message: String::new(),
            push_title: "Checkout fails".to_string(),
            push_body: "An incident you own was created.".to_string(),
            push_url: None,
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout::default(),
        })
        .await?;
    assert!(told.setting_found);
    assert_eq!(told.failed, 0);
    let mut tokens = Vec::new();
    for asked in relay.take_asked() {
        let sent = asked.json();
        let messages = sent.as_array().cloned().unwrap_or_else(|| vec![sent]);
        tokens.extend(
            messages
                .iter()
                .filter_map(|message| message["to"].as_str().map(str::to_string)),
        );
    }
    tokens.sort();
    Ok(tokens)
}

/// The app registers its phone in each project of the person, and says once that they signed
/// out: whoever has the phone then is told nothing of any of those projects (#17224).
#[tokio::test]
async fn a_phone_that_was_signed_out_is_told_nothing_of_any_project() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let relay = LocalService::start().await?;
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let (pat, _) = scene.person(false, &[members]).await?;
    let projects = projects_of(&scene, &olive, 2).await?;

    let handed_on = "ExponentPushToken[handed-on]";
    let kept = "ExponentPushToken[kept]";
    let mut rules = Vec::new();
    for project in &projects {
        for token in [handed_on, kept] {
            let said = json!({ "projectId": project, "deviceToken": token });
            rules.push((token, device_of(&register(&scene, &olive, said).await?)?));
        }
        assert_eq!(
            tell_owner(&pool, &relay, *project, &olive).await?,
            [handed_on, kept]
        );
    }
    // Pat signed in on the same phone since.
    let said = json!({ "deviceToken": handed_on });
    let of_pat = device_of(&register(&scene, &pat, said).await?)?;

    let uri = "/api/user-push/unregister";
    for _ in 0..2 {
        // Said once more, of a token no device has: the app hears the same.
        let said = Some(json!({ "deviceToken": handed_on }));
        let (status, reply) = scene.ask(&olive, Method::POST, uri, said).await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["success"], true);
    }
    for project in &projects {
        assert_eq!(
            devices_in(&pool, *project, &olive).await?,
            [(kept.to_string(), true)]
        );
        assert_eq!(tell_owner(&pool, &relay, *project, &olive).await?, [kept]);
    }
    for (token, device) in rules {
        assert_eq!(rules_of(&pool, device).await? > 0, token == kept);
    }
    assert!(is_verified(&pool, of_pat).await?);
    assert_eq!(
        tell_owner(&pool, &relay, scene.project, &pat).await?,
        [handed_on]
    );
    Ok(())
}

/// A subscription of a UnifiedPush app.
fn unified_push(id: &str) -> String {
    subscription_at(&format!("https://push.example.com/up/{id}"))
}

/// A push subscription at `endpoint`, with keys that pages can be encrypted for.
fn subscription_at(endpoint: &str) -> String {
    json!({
        "endpoint": endpoint,
        "keys": {
            "p256dh": "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            "auth": "BTBZMqHH6r4Tts7J_aSIgg"
        }
    })
    .to_string()
}

/// A tablet set up from a phone's backup says the phone's token, whichever of them registers in
/// a project first. Both are paged for as long as the phone is in use (#17225).
#[tokio::test]
async fn a_device_set_up_from_a_backup_leaves_a_phone_in_use_alone() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let relay = LocalService::start().await?;
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let projects = projects_of(&scene, &olive, 1).await?;
    for (kind, phone, tablet) in [
        (
            "ios",
            "ExponentPushToken[iphone]".to_string(),
            "ExponentPushToken[ipad]".to_string(),
        ),
        ("unifiedpush", unified_push("phone"), unified_push("tablet")),
    ] {
        let phone_says = json!({ "deviceToken": phone, "deviceType": kind });
        let tablet_says = json!({
            "deviceToken": tablet, "deviceType": kind, "previousDeviceToken": phone,
        });
        for (project, order) in projects
            .iter()
            .zip([[&phone_says, &tablet_says], [&tablet_says, &phone_says]])
        {
            // Each registers again whenever its app starts.
            for (start, says) in order.into_iter().chain(order).enumerate() {
                let mut said = says.clone();
                said["projectId"] = json!(project);
                let reply = register(&scene, &olive, said).await?;
                assert_eq!(reply["alreadyRegistered"], start > 1, "{kind}");
                assert!(rules_of(&pool, device_of(&reply)?).await? > 0, "{kind}");
            }
            let mut devices = devices_in(&pool, *project, &olive).await?;
            devices.retain(|(token, _)| *token == phone || *token == tablet);
            devices.sort();
            let mut both = [(phone.clone(), true), (tablet.clone(), true)];
            both.sort();
            assert_eq!(devices, both, "{kind}");
            if kind == "ios" {
                let told = tell_owner(&pool, &relay, *project, &olive).await?;
                assert_eq!(told, [tablet.clone(), phone.clone()]);
            }
        }
    }
    Ok(())
}

/// A phone whose token its push service said is gone comes back as the device it was in each
/// project, with the rules its owner set up for it and what it says of itself now (#17225).
#[tokio::test]
async fn a_phone_that_is_gone_is_replaced_with_its_rules() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let projects = projects_of(&scene, &olive, 1).await?;
    for (kinds, old, new) in [
        (
            ["ios", "android"],
            "ExponentPushToken[old]".to_string(),
            "ExponentPushToken[new]".to_string(),
        ),
        (
            ["unifiedpush", "unifiedpush"],
            unified_push("old"),
            unified_push("new"),
        ),
    ] {
        let mut devices = Vec::new();
        for project in &projects {
            let said = json!({
                "projectId": project, "deviceToken": old, "deviceType": kinds[0],
                "deviceName": "Old phone", "criticalAlertSound": "siren", "criticalAlertVolume": 40,
            });
            let device = device_of(&register(&scene, &olive, said).await?)?;
            // Its owner had it page them later.
            sqlx::query(
                r#"UPDATE "UserNotificationRule" SET "notifyAfterMinutes" = 10 WHERE "userPushId" = $1"#,
            )
            .bind(device)
            .execute(&pool)
            .await?;
            devices.push((project, device, rules_of(&pool, device).await?));
        }
        assert_eq!(deactivate_gone_push_device(&pool, &old, None).await?, 2);

        for (project, device, rules) in devices {
            let said = json!({
                "projectId": project, "deviceToken": new, "previousDeviceToken": old,
                "deviceType": kinds[1], "deviceName": "New phone", "criticalAlertSound": "default",
                "criticalAlertVolume": 80,
            });
            assert_eq!(device_of(&register(&scene, &olive, said).await?)?, device);
            let now: (String, String, Option<String>, String, i32, bool) = sqlx::query_as(
                r#"SELECT "deviceToken", "deviceType", "deviceName", "criticalAlertSound",
                          "criticalAlertVolume", "isVerified"
                   FROM "UserPush" WHERE "_id" = $1"#,
            )
            .bind(device)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                now,
                (
                    new.clone(),
                    kinds[1].to_string(),
                    Some("New phone".to_string()),
                    "default".to_string(),
                    80,
                    true
                )
            );
            let kept: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "UserNotificationRule"
                   WHERE "userPushId" = $1 AND "notifyAfterMinutes" = 10 AND "deletedAt" IS NULL"#,
            )
            .bind(device)
            .fetch_one(&pool)
            .await?;
            assert!(kept > 0 && kept == rules, "{kept} of {rules}");
            let mut left = devices_in(&pool, *project, &olive).await?;
            left.retain(|(token, _)| *token == old || *token == new);
            assert_eq!(left, [(new.clone(), true)]);
        }
    }
    Ok(())
}

/// A browser renewed its subscription, which its service worker says once: it is notified by the
/// new one in every project of its person, once in each (#17225).
#[tokio::test]
async fn a_browsers_new_subscription_is_used_in_every_project() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool.clone(), Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (olive, _) = scene.person(false, &[members]).await?;
    let projects = projects_of(&scene, &olive, 3).await?;
    let (old, new) = (subscription("old"), subscription("new"));
    let mut devices = Vec::new();
    for project in &projects {
        let said = json!({ "projectId": project, "deviceToken": old, "deviceType": "web" });
        devices.push(device_of(&register(&scene, &olive, said).await?)?);
    }
    // A notification to the old one already failed in the first project. The browser registered
    // with the new one in the third by itself, and its person has left the last.
    sqlx::query(r#"UPDATE "UserPush" SET "isVerified" = false WHERE "_id" = $1"#)
        .bind(devices[0])
        .execute(&pool)
        .await?;
    let said = json!({ "projectId": projects[2], "deviceToken": new, "deviceType": "web" });
    register(&scene, &olive, said).await?;
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "projectId" = $1"#)
        .bind(projects[3])
        .execute(&pool)
        .await?;

    let uri = "/api/user-push/subscription-change";
    let changed = json!({ "oldDeviceToken": old, "newDeviceToken": new });
    for updated in [2, 0] {
        // Said twice, as a worker does that heard no answer: nothing more changes.
        let (status, reply) = scene
            .ask(&olive, Method::POST, uri, Some(changed.clone()))
            .await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply, json!({ "success": true, "devicesUpdated": updated }));
        let expected: [&[(&str, bool)]; 4] = [
            &[(&new, true)],
            &[(&new, true)],
            &[(&old, false), (&new, true)],
            &[(&old, true)],
        ];
        for (project, expected) in projects.iter().zip(expected) {
            let devices = devices_in(&pool, *project, &olive).await?;
            let devices: Vec<(&str, bool)> = devices
                .iter()
                .map(|(token, is_verified)| (token.as_str(), *is_verified))
                .collect();
            assert_eq!(devices, expected);
        }
    }
    // It is the same device, with the rules its owner has for it.
    let token: String =
        sqlx::query_scalar(r#"SELECT "deviceToken" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(devices[1])
            .fetch_one(&pool)
            .await?;
    assert_eq!(token, new);
    assert!(rules_of(&pool, devices[1]).await? > 0);

    // Notifications were blocked for the site: the list says that nothing reaches the browser.
    let lost = json!({ "oldDeviceToken": new, "newDeviceToken": null });
    let (status, reply) = scene.ask(&olive, Method::POST, uri, Some(lost)).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({ "success": true, "devicesUpdated": 3 }));
    for project in &projects[..3] {
        let devices = devices_in(&pool, *project, &olive).await?;
        assert!(devices.iter().all(|(_, is_verified)| !is_verified));
    }
    Ok(())
}
