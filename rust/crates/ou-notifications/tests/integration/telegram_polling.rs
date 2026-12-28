//! `Telegram:PollUpdates` (#14510), against a local fake of Telegram's Bot API
//! and a real PostgreSQL: a run fetches the bot's messages with Node's
//! `getUpdates`, links a member's chat once - the code burnt, the method's
//! default rules added, the bot's reply sent - and confirms what it handled;
//! a code of a non-member, an expired one or one used before links nothing;
//! a webhook in the way is removed; a message that could not be handled is
//! fetched again while it is young.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::messaging_push::TelegramClient;
use ou_notifications::router::stores::{NotificationDataStore, PgNotificationDataStore};
use ou_notifications::telegram_polling::{run_telegram_polling, TelegramPollOutcome};
use ou_notifications::telegram_updates::{
    VerificationCodeRateLimit, VerificationCodeRateLimitConfig, INVALID_LINK_REPLY, NO_CODE_REPLY,
    TOO_MANY_ATTEMPTS_REPLY, VERIFIED_REPLY,
};
use ou_security::InMemoryRateLimitStore;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BOT_TOKEN: &str = "123456:poll-test-token";

/// What the fake Bot API was asked, and what it answers.
#[derive(Default)]
struct Fake {
    /// Every call: the method and its JSON body.
    calls: Mutex<Vec<(String, Value)>>,
    /// The updates the next long poll answers with, once.
    updates: Mutex<Vec<Value>>,
    /// A refusal every `getUpdates` answers with.
    refusal: Mutex<Option<(StatusCode, String)>>,
}

impl Fake {
    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().clone()
    }

    fn methods(&self) -> Vec<String> {
        self.calls().into_iter().map(|(method, _)| method).collect()
    }

    fn replies(&self) -> Vec<Value> {
        self.calls()
            .into_iter()
            .filter(|(method, _)| method == "sendMessage")
            .map(|(_, body)| body)
            .collect()
    }
}

async fn answer(
    State(fake): State<Arc<Fake>>,
    Path((bot, method)): Path<(String, String)>,
    body: Bytes,
) -> axum::response::Response {
    assert_eq!(bot, format!("bot{BOT_TOKEN}"), "the bot's own token");
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.calls.lock().push((method.clone(), body.clone()));
    match method.as_str() {
        "getUpdates" => {
            if let Some((status, description)) = fake.refusal.lock().clone() {
                return (
                    status,
                    Json(json!({ "ok": false, "error_code": status.as_u16(), "description": description })),
                )
                    .into_response();
            }
            let is_long_poll = body.get("offset").is_none();
            let result = if is_long_poll {
                std::mem::take(&mut *fake.updates.lock())
            } else {
                Vec::new()
            };
            Json(json!({ "ok": true, "result": result })).into_response()
        }
        "sendMessage" => Json(json!({ "ok": true, "result": { "message_id": 7 } })).into_response(),
        "deleteWebhook" => Json(json!({ "ok": true, "result": true })).into_response(),
        _ => (StatusCode::NOT_FOUND, Json(json!({ "ok": false }))).into_response(),
    }
}

async fn start_fake() -> Result<(Arc<Fake>, TelegramClient), Box<dyn std::error::Error>> {
    let fake = Arc::new(Fake::default());
    let app = Router::new()
        .route("/{bot}/{method}", post(answer))
        .with_state(Arc::clone(&fake));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, TelegramClient::new(base)))
}

/// A verification token as OneUptime mints one, issued `age_seconds` ago.
fn token(age_seconds: i64) -> String {
    let mut seconds = Utc::now().timestamp() - age_seconds;
    let mut digits = Vec::new();
    while seconds > 0 {
        let digit = u32::try_from(seconds % 36).unwrap_or_default();
        digits.push(std::char::from_digit(digit, 36).unwrap_or('0'));
        seconds /= 36;
    }
    let issued: String = digits.iter().rev().collect();
    let random = URL_SAFE_NO_PAD.encode(Uuid::new_v4().as_bytes().repeat(2));
    format!("{issued:0>8}_{}", &random[..43])
}

struct Seeded {
    project_id: Uuid,
    user_id: Uuid,
}

/// A project with two incident severities and an alert severity, and a user
/// who is a member of it when `is_member`.
async fn seed(pool: &PgPool, is_member: bool) -> Result<Seeded, sqlx::Error> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Polling', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("polling-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Alice', $3, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("alice-{}@example.com", user_id.simple()))
    .bind(format!("alice-{}", user_id.simple()))
    .execute(pool)
    .await?;
    for (table, name, order) in [
        ("IncidentSeverity", "Critical", 1),
        ("IncidentSeverity", "Minor", 2),
        ("AlertSeverity", "High", 1),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '#ff0000', $5, NOW(), NOW(), 1)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
        .bind(order)
        .execute(pool)
        .await?;
    }
    if is_member {
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("ops-{}", team_id.simple()))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    }
    Ok(Seeded {
        project_id,
        user_id,
    })
}

/// A pending Telegram method of the seeded user with `code`.
async fn pending_telegram(pool: &PgPool, seeded: &Seeded, code: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserTelegram" ("_id", "projectId", "userId", "verificationCode", "isVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(seeded.project_id)
    .bind(seeded.user_id)
    .bind(code)
    .execute(pool)
    .await?;
    Ok(id)
}

fn store_of(pool: &PgPool) -> PgNotificationDataStore {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "telegram-polling-test-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    );
    PgNotificationDataStore::new(pool.clone(), Arc::new(service))
}

fn start_update(update_id: i64, chat_id: i64, text: &str, age_seconds: i64) -> Value {
    json!({
        "update_id": update_id,
        "message": {
            "message_id": update_id,
            "date": Utc::now().timestamp() - age_seconds,
            "chat": { "id": chat_id, "type": "private" },
            "from": { "id": chat_id, "username": "alice_ops" },
            "text": text,
        }
    })
}

fn rate_limit() -> VerificationCodeRateLimit {
    VerificationCodeRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        VerificationCodeRateLimitConfig::default(),
    )
}

async fn telegram_row(
    pool: &PgPool,
    id: Uuid,
) -> Result<(bool, Option<String>, String), sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "isVerified", "telegramChatId", "verificationCode" FROM "UserTelegram" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get::<Option<bool>, _>("isVerified")?
            .unwrap_or(false),
        row.try_get("telegramChatId")?,
        row.try_get("verificationCode")?,
    ))
}

async fn rules_of(pool: &PgPool, telegram_id: Uuid) -> Result<Vec<(String, i32)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "ruleType", "notifyAfterMinutes" FROM "UserNotificationRule"
           WHERE "userTelegramId" = $1 AND "deletedAt" IS NULL ORDER BY "ruleType""#,
    )
    .bind(telegram_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| Ok((row.try_get("ruleType")?, row.try_get("notifyAfterMinutes")?)))
        .collect()
}

async fn poll(
    client: &TelegramClient,
    store: &PgNotificationDataStore,
    limit: &VerificationCodeRateLimit,
) -> Result<ou_notifications::telegram_polling::TelegramPollResult, Box<dyn std::error::Error>> {
    Ok(run_telegram_polling(
        &Semaphore::in_process(),
        client,
        store,
        Some(limit),
        15,
        None,
        None,
    )
    .await?)
}

#[tokio::test]
async fn a_member_s_chat_is_linked_once_with_its_default_rules_and_a_reply() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, client) = start_fake().await?;
    let store = store_of(&pool);
    let seeded = seed(&pool, true).await?;
    let code = token(60);
    let telegram_id = pending_telegram(&pool, &seeded, &code).await?;
    store
        .save_global_telegram_config(Some(BOT_TOKEN), Some("oneuptime_bot"), None, Some(true))
        .await?;
    let limit = rate_limit();

    fake.updates
        .lock()
        .push(start_update(100, 5550001, &format!("/start {code}"), 5));
    let run = poll(&client, &store, &limit).await?;
    assert_eq!(run.outcome, TelegramPollOutcome::Polled);
    assert_eq!(run.handled_updates, 1);

    let (is_verified, chat_id, stored_code) = telegram_row(&pool, telegram_id).await?;
    assert!(is_verified);
    assert_eq!(chat_id.as_deref(), Some("5550001"));
    assert_ne!(stored_code, code, "the code is burnt as it is used");
    assert_eq!(stored_code.len(), 64);

    // Two incident severities (incident and incident episode rules), one alert
    // severity (alert and alert episode), and the two shift rules, at once.
    let rules = rules_of(&pool, telegram_id).await?;
    let count = |rule_type: &str| rules.iter().filter(|(t, _)| t == rule_type).count();
    assert_eq!(count("When incident on-call policy is executed"), 2);
    assert_eq!(count("When incident episode on-call policy is executed"), 2);
    assert_eq!(count("When alert on-call policy is executed"), 1);
    assert_eq!(count("When alert episode on-call policy is executed"), 1);
    assert_eq!(count("When user goes on call"), 1);
    assert_eq!(count("When user goes off call"), 1);
    assert!(rules.iter().all(|(_, wait)| *wait == 0));

    assert_eq!(
        fake.calls(),
        vec![
            (
                "getUpdates".to_string(),
                json!({ "timeout": 20, "limit": 20, "allowed_updates": ["message"] })
            ),
            (
                "sendMessage".to_string(),
                json!({ "chat_id": "5550001", "text": VERIFIED_REPLY })
            ),
            (
                "getUpdates".to_string(),
                json!({ "offset": 101, "limit": 1, "timeout": 0, "allowed_updates": ["message"] })
            ),
        ]
    );

    // The same message again - from another chat that saw the link - links nothing.
    fake.updates
        .lock()
        .push(start_update(101, 5550002, &format!("/start {code}"), 5));
    let again = poll(&client, &store, &limit).await?;
    assert_eq!(again.handled_updates, 1);
    let (_, chat_id, _) = telegram_row(&pool, telegram_id).await?;
    assert_eq!(chat_id.as_deref(), Some("5550001"));
    assert_eq!(
        rules_of(&pool, telegram_id).await?.len(),
        8,
        "no rule twice"
    );
    assert_eq!(
        fake.replies().last(),
        Some(&json!({ "chat_id": "5550002", "text": INVALID_LINK_REPLY }))
    );
    Ok(())
}

#[tokio::test]
async fn a_default_ladder_sets_the_waits_and_a_non_member_or_expired_link_links_nothing(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, client) = start_fake().await?;
    let store = store_of(&pool);
    let limit = rate_limit();

    // Not a member of the project.
    let outsider = seed(&pool, false).await?;
    store
        .save_global_telegram_config(Some(BOT_TOKEN), None, None, Some(true))
        .await?;
    let outsider_code = token(60);
    let outsider_telegram = pending_telegram(&pool, &outsider, &outsider_code).await?;
    // A member whose link is older than a link lasts.
    let member = seed(&pool, true).await?;
    let expired_code = token(16 * 60);
    let expired_telegram = pending_telegram(&pool, &member, &expired_code).await?;
    // A member of a project whose default ladder pages Telegram after 5 and 15 minutes.
    let laddered = seed(&pool, true).await?;
    sqlx::query(r#"UPDATE "Project" SET "defaultPagingLadder" = $2 WHERE "_id" = $1"#)
        .bind(laddered.project_id)
        .bind(json!([
            { "channel": "Push", "notifyAfterMinutes": 0 },
            { "channel": "Telegram", "notifyAfterMinutes": 15 },
            { "channel": "Telegram", "notifyAfterMinutes": 5 },
        ]))
        .execute(&pool)
        .await?;
    let laddered_code = token(30);
    let laddered_telegram = pending_telegram(&pool, &laddered, &laddered_code).await?;

    fake.updates.lock().extend([
        start_update(200, 6000001, &format!("/start {outsider_code}"), 5),
        start_update(201, 6000002, &format!("/start {expired_code}"), 5),
        start_update(202, 6000003, &format!("/start {laddered_code}"), 5),
        start_update(203, 6000004, "/start", 5),
        start_update(204, 6000005, "hello there", 5),
    ]);
    let run = poll(&client, &store, &limit).await?;
    assert_eq!(run.handled_updates, 5);

    assert!(!telegram_row(&pool, outsider_telegram).await?.0);
    assert!(!telegram_row(&pool, expired_telegram).await?.0);
    assert!(rules_of(&pool, outsider_telegram).await?.is_empty());
    assert!(telegram_row(&pool, laddered_telegram).await?.0);
    let rules = rules_of(&pool, laddered_telegram).await?;
    let on_call: Vec<i32> = rules
        .iter()
        .filter(|(t, _)| t == "When incident on-call policy is executed")
        .map(|(_, wait)| *wait)
        .collect();
    assert_eq!(on_call.len(), 4, "two severities, two waits each");
    assert!(on_call.contains(&5) && on_call.contains(&15));

    assert_eq!(
        fake.replies(),
        vec![
            json!({ "chat_id": "6000001", "text": INVALID_LINK_REPLY }),
            json!({ "chat_id": "6000002", "text": INVALID_LINK_REPLY }),
            json!({ "chat_id": "6000003", "text": VERIFIED_REPLY }),
            json!({ "chat_id": "6000004", "text": NO_CODE_REPLY }),
        ]
    );
    let confirm = fake.calls().last().cloned().ok_or("a confirmation")?;
    assert_eq!(confirm.1["offset"], json!(205));
    Ok(())
}

#[tokio::test]
async fn a_chat_that_tries_too_often_is_told_once_and_then_ignored() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, client) = start_fake().await?;
    let store = store_of(&pool);
    seed(&pool, true).await?;
    store
        .save_global_telegram_config(Some(BOT_TOKEN), None, None, Some(true))
        .await?;
    let limit = rate_limit();
    let guesses: Vec<Value> = (0..12)
        .map(|n| start_update(300 + n, 7000001, &format!("/start {}", token(10)), 5))
        .collect();
    fake.updates.lock().extend(guesses);
    poll(&client, &store, &limit).await?;
    let replies = fake.replies();
    assert_eq!(
        replies.len(),
        11,
        "ten answered, then one warning, then none"
    );
    assert!(replies[..10]
        .iter()
        .all(|reply| reply["text"] == json!(INVALID_LINK_REPLY)));
    assert_eq!(replies[10]["text"], json!(TOO_MANY_ATTEMPTS_REPLY));
    Ok(())
}

#[tokio::test]
async fn polling_off_asks_telegram_nothing_and_a_webhook_in_the_way_is_removed() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, client) = start_fake().await?;
    let store = store_of(&pool);
    seed(&pool, true).await?;
    let limit = rate_limit();

    store
        .save_global_telegram_config(Some(BOT_TOKEN), None, None, Some(false))
        .await?;
    assert_eq!(
        poll(&client, &store, &limit).await?.outcome,
        TelegramPollOutcome::Off
    );
    assert!(fake.calls().is_empty());

    store
        .save_global_telegram_config(None, None, None, Some(true))
        .await?;
    *fake.refusal.lock() = Some((
        StatusCode::CONFLICT,
        "Conflict: can't use getUpdates method while webhook is active; use deleteWebhook to delete the webhook first".to_string(),
    ));
    assert_eq!(
        poll(&client, &store, &limit).await?.outcome,
        TelegramPollOutcome::WebhookRemoved
    );
    assert_eq!(
        fake.calls().last(),
        Some(&(
            "deleteWebhook".to_string(),
            json!({ "drop_pending_updates": false })
        ))
    );

    *fake.refusal.lock() = Some((StatusCode::UNAUTHORIZED, "Unauthorized".to_string()));
    assert_eq!(
        poll(&client, &store, &limit).await?.outcome,
        TelegramPollOutcome::Failed
    );
    assert_eq!(
        fake.methods().last().map(String::as_str),
        Some("getUpdates")
    );
    Ok(())
}

#[tokio::test]
async fn a_message_that_cannot_be_handled_is_fetched_again_while_young() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (fake, client) = start_fake().await?;
    let store = store_of(&pool);
    seed(&pool, true).await?;
    store
        .save_global_telegram_config(Some(BOT_TOKEN), None, None, Some(true))
        .await?;
    let limit = rate_limit();
    // The database cannot be read: every claim fails.
    sqlx::query(r#"ALTER TABLE "UserTelegram" RENAME TO "UserTelegramAway""#)
        .execute(&pool)
        .await?;

    fake.updates.lock().push(start_update(
        400,
        8000001,
        &format!("/start {}", token(10)),
        30,
    ));
    let young = poll(&client, &store, &limit).await?;
    assert_eq!(young.handled_updates, 0);
    assert_eq!(
        fake.methods(),
        vec!["getUpdates".to_string()],
        "nothing is confirmed: the next run fetches it again"
    );

    fake.updates.lock().push(start_update(
        401,
        8000002,
        &format!("/start {}", token(10)),
        600,
    ));
    poll(&client, &store, &limit).await?;
    let confirm = fake.calls().last().cloned().ok_or("a confirmation")?;
    assert_eq!(confirm.0, "getUpdates");
    assert_eq!(confirm.1["offset"], json!(402), "an old message is dropped");
    Ok(())
}
