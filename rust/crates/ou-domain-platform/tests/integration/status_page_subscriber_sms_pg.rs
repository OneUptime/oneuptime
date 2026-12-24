//! A phone subscriber's own texts on a test PostgreSQL, as Node's
//! `StatusPageSubscriberService.sendText` sent them (#15426): a visitor signs up by text on a
//! public status page, confirms, and asks for the link to manage the subscription, through the
//! routes a server mounts. Each text goes out through the page's own Call & SMS config, else
//! through the server's settings as Admin Dashboard > Settings keeps them - never through the
//! project's default config - with a row in the project's SMS log, the project's balance
//! charged when the server's account sends it on a billed install, and OneUptime Health >
//! Delivery told on whose settings it went. Each test looks at what Twilio was asked, the SMS
//! log, the balance and the counts in Valkey, never at what a sender reported.
use crate::common;
use crate::common::stored_jobs::StoredJobs;
use crate::common::{send_json, TestResult};
use crate::first_messages_pg::{worker_of, FIRST_MESSAGE};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::ModelEventEmitters;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryLedger, LedgerRead, HOUR_MS};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState};
use ou_domain_platform::status_page_subscribers::LiveSubscriberNotifier;
use ou_security::InMemoryRateLimitStore;
use ou_workers::user_notifications::ChannelDispatcher;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const BASE_URL: &str = "https://oneuptime.example.test";

/// What Twilio was asked: the path (with the account) and the form's fields.
#[derive(Debug, Clone)]
struct TwilioRequest {
    path: String,
    form: BTreeMap<String, String>,
}

/// A Twilio stand-in on `127.0.0.1` that takes every message, keeping what it was asked.
async fn fake_twilio() -> TestResult<(String, Arc<Mutex<Vec<TwilioRequest>>>)> {
    let asked: Arc<Mutex<Vec<TwilioRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&asked);
    let app = Router::new().fallback(move |request: Request<Body>| {
        let kept = Arc::clone(&kept);
        async move {
            let path = request.uri().path().to_string();
            let bytes = to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let form = url::form_urlencoded::parse(&bytes).into_owned().collect();
            let sid = format!("SM{}", Uuid::new_v4().simple());
            kept.lock().push(TwilioRequest { path, form });
            (
                StatusCode::CREATED,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                json!({ "sid": sid, "status": "queued" }).to_string(),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, asked))
}

/// One row of the project's SMS log.
#[derive(Debug, Clone)]
struct SmsLogRow {
    to_number: String,
    from_number: Option<String>,
    sms_text: String,
    status: String,
    status_message: String,
    cost_cents: i32,
    provider_type: Option<String>,
    provider_message_id: Option<String>,
    status_page_id: Option<Uuid>,
}

async fn sms_log(pool: &PgPool, project_id: Uuid) -> TestResult<Vec<SmsLogRow>> {
    let rows = sqlx::query(
        r#"SELECT "toNumber", "fromNumber", "smsText", "status", "statusMessage",
                  "smsCostInUSDCents", "providerType", "providerMessageId", "statusPageId"
           FROM "SmsLog" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut log = Vec::new();
    for row in rows {
        log.push(SmsLogRow {
            to_number: row.try_get("toNumber")?,
            from_number: row.try_get("fromNumber")?,
            sms_text: row
                .try_get::<Option<String>, _>("smsText")?
                .unwrap_or_default(),
            status: row.try_get("status")?,
            status_message: row
                .try_get::<Option<String>, _>("statusMessage")?
                .unwrap_or_default(),
            cost_cents: row.try_get("smsCostInUSDCents")?,
            provider_type: row.try_get("providerType")?,
            provider_message_id: row.try_get("providerMessageId")?,
            status_page_id: row.try_get("statusPageId")?,
        });
    }
    Ok(log)
}

/// Waits for the text to `to` that Twilio took - it has an ID then, and is `Sending` until Twilio
/// reports on it - or that did not go out: the texts are not waited for by the routes that send
/// them, as Node's were not.
async fn settled_text_to(
    pool: &PgPool,
    project_id: Uuid,
    to: &str,
    nth: usize,
) -> TestResult<SmsLogRow> {
    for _ in 0..100 {
        let settled: Vec<SmsLogRow> = sms_log(pool, project_id)
            .await?
            .into_iter()
            .filter(|row| row.to_number == to)
            .filter(|row| row.status != "Sending" || row.provider_message_id.is_some())
            .collect();
        if let Some(row) = settled.get(nth) {
            return Ok(row.clone());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!("no settled text {nth} to {to}").into())
}

async fn balance(pool: &PgPool, project_id: Uuid) -> TestResult<i32> {
    Ok(sqlx::query_scalar(
        r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?)
}

/// The project, its two Twilio configs (the one the owned page sends through, and the
/// project's default for SMS), its two public pages taking phone subscribers (one with its
/// own config, one without), and the server's Twilio account in Admin Dashboard > Settings.
struct Seeded {
    project_id: Uuid,
    owned_page_id: Uuid,
    servers_page_id: Uuid,
}

async fn seed(pool: &PgPool) -> TestResult<Seeded> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt",
                                  "enableSmsNotifications", "smsOrCallCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW(), TRUE, 1000)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(pool)
    .await?;
    let page_config_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "projectId", "name", "slug", "twilioAccountSID", "twilioAuthToken",
            "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "usedFor",
            "isProjectDefaultForSms", "isProjectDefaultForCalls", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Status page texts', 'status-page-texts', 'ACpage', 'page-token',
                   '+15550001000', '+15550001001', 'Calls and SMS', FALSE, FALSE, NOW(), NOW(), 1),
                  ($3, $2, 'On-call texts', 'on-call-texts', 'ACprojectdefault', 'default-token',
                   '+15550003000', NULL, 'Calls and SMS', TRUE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(page_config_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;
    let owned_page_id = Uuid::new_v4();
    let servers_page_id = Uuid::new_v4();
    for (page_id, name, config_id) in [
        (owned_page_id, "Acme Status", Some(page_config_id)),
        (servers_page_id, "Acme Cloud", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPage" (
                 "_id", "version", "projectId", "name", "slug", "pageTitle",
                 "isPublicStatusPage", "enableSmsSubscribers", "callSmsConfigId",
                 "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $3, TRUE, TRUE, $5, NOW(), NOW())"#,
        )
        .bind(page_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("status-{}", page_id.simple()))
        .bind(config_id)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "twilioAccountSID" = 'ACserver', "twilioAuthToken" = 'server-token',
               "twilioPrimaryPhoneNumber" = '+15550002000'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(Seeded {
        project_id,
        owned_page_id,
        servers_page_id,
    })
}

/// The routes as a server mounts them on `pool`, and its worker, which sends a new subscriber its
/// first text: a phone subscriber's texts go out through `twilio` on a billed install that charges
/// 10 cents a part.
async fn server(pool: &PgPool, twilio: &str) -> TestResult<(Router, StoredJobs)> {
    let env = EnvSource::from_pairs([("SMS_DEFAULT_COST_IN_CENTS", "10")]);
    let config = PlatformConfig {
        host: "oneuptime.example.test".to_string(),
        ..PlatformConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let notifier = LiveSubscriberNotifier::from_env(
        Some(pool.clone()),
        &env,
        true,
        "oneuptime.example.test",
        BASE_URL,
    )
    .with_sms_dispatcher(
        ChannelDispatcher::new(pool.clone(), None, &env, true, BASE_URL)
            .with_twilio_base_url(twilio.to_string()),
    );
    let state = PlatformDomainState::for_server(
        config,
        store,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(1024)),
        ModelEventEmitters::recording(),
        &env,
    )
    .with_subscriber_notifier(Arc::new(notifier));
    let state = Arc::new(state);
    let worker = worker_of(pool, &state).await?;
    Ok((common::router(state), worker))
}

/// The value of `name` in the query of the first link of `text`.
fn query_value(text: &str, name: &str) -> Option<String> {
    let link = text
        .split_whitespace()
        .find(|word| word.starts_with("https://"))?;
    let parsed = url::Url::parse(link).ok()?;
    parsed
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The counts the Delivery page reads, `channel|config|on-call|outcome|reason`, taken out of
/// Valkey after.
async fn counted_and_cleared(
    valkey: &ValkeyCacheBackend,
    ledger: &DeliveryLedger,
    expected: u64,
) -> TestResult<Vec<(String, u64)>> {
    let mut read = LedgerRead::default();
    for _ in 0..50 {
        read = ledger.read(chrono::Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let hour = chrono::Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    for hour in [hour - HOUR_MS, hour] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    for config in DeliveryConfig::ALL {
        valkey
            .delete(&ledger.failed_projects_key(DeliveryChannel::Sms, config))
            .await?;
    }
    let mut fields: Vec<(String, u64)> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    fields.sort();
    Ok(fields)
}

/// What a subscriber's confirmation text asked Twilio to say: the code its link carries.
fn confirmation_code(asked: &[TwilioRequest], to: &str) -> TestResult<String> {
    asked
        .iter()
        .find(|request| request.form.get("To").map(String::as_str) == Some(to))
        .and_then(|request| request.form.get("Body"))
        .and_then(|body| query_value(body, "verification-token"))
        .ok_or_else(|| format!("no confirmation text to {to} carries a code").into())
}

/// Opens the confirmation link of the subscriber to `to` on `page_id`.
async fn confirm(
    router: &Router,
    pool: &PgPool,
    asked: &Mutex<Vec<TwilioRequest>>,
    page_id: Uuid,
    to: &str,
) -> TestResult<String> {
    let code = confirmation_code(&asked.lock(), to)?;
    let subscriber_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "StatusPageSubscriber" WHERE "statusPageId" = $1"#)
            .bind(page_id)
            .fetch_one(pool)
            .await?;
    let confirmed = common::send(
        router,
        Method::GET,
        &format!("/api/status-page/confirm-subscription/{subscriber_id}?verification-token={code}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(confirmed.status, StatusCode::OK, "{:?}", confirmed.text());
    Ok(code)
}

/// A visitor signs up by text on a page with its own Twilio config, and another on a page
/// without one; each confirms and is welcomed; the first asks for the link to manage its
/// subscription; then the second does, after the server's Twilio account was taken out of
/// Admin Dashboard > Settings. The page's own config sends its texts, free; the server's
/// account sends the other page's, charged - never the project's default config; nothing sends
/// the last one, which the SMS log says. Each is in the project's SMS log for its page, and
/// counted on whose settings it went.
#[tokio::test]
async fn a_phone_subscriber_is_texted_through_its_page_s_sms_config_or_the_server_s() -> TestResult
{
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let prefix = format!("ou-domain-platform-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    ou_delivery_ledger::install(ledger.clone());
    let seeded = seed(&pool).await?;
    let (twilio, asked) = fake_twilio().await?;
    let (router, worker) = server(&pool, &twilio).await?;
    let (first, second) = ("+14155550101", "+14155550102");

    // 1. Signed up on the page with its own config, and on the page without one.
    for (page_id, to) in [
        (seeded.owned_page_id, first),
        (seeded.servers_page_id, second),
    ] {
        let signed_up = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/subscribe/{page_id}"),
            &[],
            &json!({ "subscriberPhone": to }),
        )
        .await?;
        assert_eq!(signed_up.status, StatusCode::OK, "{:?}", signed_up.text());
        assert_eq!(worker.run(FIRST_MESSAGE).await?.len(), 1);
        settled_text_to(&pool, seeded.project_id, to, 0).await?;
    }

    // 2. Each confirms with the code its text carried, and is welcomed.
    let first_code = confirm(&router, &pool, &asked, seeded.owned_page_id, first).await?;
    settled_text_to(&pool, seeded.project_id, first, 1).await?;
    let second_code = confirm(&router, &pool, &asked, seeded.servers_page_id, second).await?;
    settled_text_to(&pool, seeded.project_id, second, 1).await?;

    // 3. The first asks for its manage link: through its page's config again.
    let asked_for_link = send_json(
        &router,
        Method::POST,
        &format!(
            "/api/status-page/manage-subscription/{}",
            seeded.owned_page_id
        ),
        &[],
        &json!({ "subscriberPhone": first }),
    )
    .await?;
    assert_eq!(asked_for_link.status, StatusCode::OK);
    settled_text_to(&pool, seeded.project_id, first, 2).await?;

    // 4. With the server's account taken out, nothing sends the second's manage link.
    let balance_before_nothing = balance(&pool, seeded.project_id).await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "twilioAccountSID" = NULL, "twilioAuthToken" = NULL,
               "twilioPrimaryPhoneNumber" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let asked_for_link = send_json(
        &router,
        Method::POST,
        &format!(
            "/api/status-page/manage-subscription/{}",
            seeded.servers_page_id
        ),
        &[],
        &json!({ "subscriberPhone": second }),
    )
    .await?;
    assert_eq!(asked_for_link.status, StatusCode::OK);
    settled_text_to(&pool, seeded.project_id, second, 2).await?;
    let log = sms_log(&pool, seeded.project_id).await?;
    let balance_after = balance(&pool, seeded.project_id).await?;
    let counted = counted_and_cleared(&valkey, &ledger, 6).await?;
    let asked = asked.lock().clone();
    pool.close().await;
    drop(database);

    // Twilio was asked five times: three on the page's account, from its SMS number; two on
    // the server's, from its number - never on the project's default account.
    let accounts: Vec<(&str, &str, &str)> = asked
        .iter()
        .map(|request| {
            (
                request.path.as_str(),
                request
                    .form
                    .get("To")
                    .map(String::as_str)
                    .unwrap_or_default(),
                request
                    .form
                    .get("From")
                    .map(String::as_str)
                    .unwrap_or_default(),
            )
        })
        .collect();
    let on_page = (
        "/2010-04-01/Accounts/ACpage/Messages.json",
        first,
        "+15550001001",
    );
    let on_server = (
        "/2010-04-01/Accounts/ACserver/Messages.json",
        second,
        "+15550002000",
    );
    assert_eq!(
        accounts,
        vec![on_page, on_server, on_page, on_server, on_page]
    );
    // In Node's words, the links as written, each reported on at the server's own address.
    let bodies: Vec<&str> = asked
        .iter()
        .map(|request| {
            request
                .form
                .get("Body")
                .map(String::as_str)
                .unwrap_or_default()
        })
        .collect();
    for (body, page, code) in [
        (bodies[0], "Acme Status", &first_code),
        (bodies[1], "Acme Cloud", &second_code),
    ] {
        assert!(
            body.starts_with(&format!("Confirm your subscription to {page} by text message within 24 hours. Not you? Ignore this and you will not be subscribed. https://oneuptime.example.test/status-page/")),
            "{body}"
        );
        assert!(body.ends_with(code.as_str()), "{body}");
    }
    for (body, page) in [(bodies[2], "Acme Status"), (bodies[3], "Acme Cloud")] {
        assert!(
            body.starts_with(&format!("You have been subscribed to {page}. To unsubscribe, click on the link: https://oneuptime.example.test/status-page/")),
            "{body}"
        );
    }
    assert!(
        bodies[4].starts_with("You have selected to manage your subscription for the status page: Acme Status. You can manage your subscription here: https://oneuptime.example.test/status-page/"),
        "{}",
        bodies[4]
    );
    for request in &asked {
        let callback = request
            .form
            .get("StatusCallback")
            .cloned()
            .unwrap_or_default();
        assert!(
            callback.starts_with(&format!("{BASE_URL}/notification/sms/status-callback/")),
            "{callback}"
        );
    }

    // The SMS log: each text for its page, on whose account it went, what it cost.
    assert_eq!(log.len(), 6, "{log:?}");
    let (sent, not_sent): (Vec<&SmsLogRow>, Vec<&SmsLogRow>) = log
        .iter()
        .partition(|row| row.provider_message_id.is_some());
    assert_eq!(sent.len(), 5, "{log:?}");
    for row in &sent {
        // On its way until Twilio reports on it.
        assert_eq!(row.status, "Sending", "{row:?}");
        let (page, from) = if row.to_number == first {
            (seeded.owned_page_id, "+15550001001")
        } else {
            (seeded.servers_page_id, "+15550002000")
        };
        assert_eq!(row.status_page_id, Some(page), "{row:?}");
        assert_eq!(row.from_number.as_deref(), Some(from), "{row:?}");
        assert_eq!(row.provider_type.as_deref(), Some("Twilio"), "{row:?}");
        // Through the page's own account a text is free; through the server's, it is charged
        // 10 cents a part, from the project's balance.
        if row.to_number == first {
            assert_eq!(row.cost_cents, 0, "{row:?}");
        } else {
            assert!(row.cost_cents >= 10 && row.cost_cents % 10 == 0, "{row:?}");
        }
        // A link's code or token is kept out of the log, which more people read than may use it.
        for code in [&first_code, &second_code] {
            assert!(!row.sms_text.contains(code.as_str()), "{row:?}");
        }
    }
    let charged: i32 = sent.iter().map(|row| row.cost_cents).sum();
    assert_eq!(balance_before_nothing, 1000 - charged);
    // Nothing sent the last one: the log says so, and nothing was charged.
    let [not_sent] = not_sent.as_slice() else {
        return Err(format!("{log:?}").into());
    };
    assert_eq!(not_sent.to_number, second);
    assert_eq!(not_sent.status, "Error", "{not_sent:?}");
    assert!(
        not_sent
            .status_message
            .starts_with("No Twilio account is set up to send SMS."),
        "{not_sent:?}"
    );
    assert_eq!(not_sent.status_page_id, Some(seeded.servers_page_id));
    assert_eq!(not_sent.cost_cents, 0);
    assert_eq!(balance_after, balance_before_nothing);

    // OneUptime Health > Delivery: on whose settings each went, and how.
    assert_eq!(
        counted,
        vec![
            ("sms|project|0|sent|".to_string(), 3),
            ("sms|server|0|failed|".to_string(), 1),
            ("sms|server|0|sent|".to_string(), 2),
        ]
    );
    Ok(())
}

/// #15502: a phone subscriber's texts are written in its language, else its page's Default
/// Language. On a page whose default is Russian, a visitor whose request names no language
/// follows it, and the page's name - typographic quotes and a dash - goes out as written
/// (UCS-2, Node's `writeSmsMessage`); the manage link asked for in English is OneUptime's words
/// in GSM-7's look-alikes; and once the page has its own template of the manage link's text,
/// that goes out as written. Each is what Twilio was asked to send.
#[tokio::test]
async fn a_phone_subscriber_is_texted_in_its_page_s_language_or_the_page_s_own_template(
) -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seeded = seed(&pool).await?;
    let page_name = "Acme \u{201C}Cloud\u{201D} \u{2014} EU";
    sqlx::query(
        r#"UPDATE "StatusPage" SET "defaultLanguage" = 'ru', "pageTitle" = $2 WHERE "_id" = $1"#,
    )
    .bind(seeded.owned_page_id)
    .bind(page_name)
    .execute(&pool)
    .await?;
    let (twilio, asked) = fake_twilio().await?;
    let (router, worker) = server(&pool, &twilio).await?;
    let to = "+14155550111";

    let signed_up = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{}", seeded.owned_page_id),
        &[],
        &json!({ "subscriberPhone": to }),
    )
    .await?;
    assert_eq!(signed_up.status, StatusCode::OK, "{:?}", signed_up.text());
    assert_eq!(worker.run(FIRST_MESSAGE).await?.len(), 1);
    let confirmation = settled_text_to(&pool, seeded.project_id, to, 0).await?;
    assert!(
        confirmation.sms_text.starts_with(&format!(
            "Подтвердите SMS-подписку на {page_name} в течение 24 ч."
        )),
        "{}",
        confirmation.sms_text
    );

    confirm(&router, &pool, &asked, seeded.owned_page_id, to).await?;
    let welcome = settled_text_to(&pool, seeded.project_id, to, 1).await?;
    assert!(
        welcome.sms_text.starts_with(&format!(
            "Вы подписались на {page_name}. Чтобы отписаться, откройте ссылку: https://"
        )),
        "{}",
        welcome.sms_text
    );

    let manage_link = |accept_language: Option<&'static str>| {
        let router = router.clone();
        let page_id = seeded.owned_page_id;
        async move {
            let headers: Vec<(&str, &str)> = accept_language
                .map(|language| vec![("accept-language", language)])
                .unwrap_or_default();
            let asked_for = send_json(
                &router,
                Method::POST,
                &format!("/api/status-page/manage-subscription/{page_id}"),
                &headers,
                &json!({ "subscriberPhone": to }),
            )
            .await?;
            assert_eq!(asked_for.status, StatusCode::OK);
            TestResult::Ok(())
        }
    };
    manage_link(Some("en-US,en;q=0.9")).await?;
    let in_english = settled_text_to(&pool, seeded.project_id, to, 2).await?;
    assert!(
        in_english.sms_text.starts_with(
            "You have selected to manage your subscription for the status page: Acme \"Cloud\" - EU. You can manage your subscription here: https://oneuptime.example.test/status-page/"
        ),
        "{}",
        in_english.sms_text
    );

    // The page's own template of the manage link's text.
    let template_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriberNotificationTemplate"
               ("_id", "version", "projectId", "templateName", "eventType", "notificationMethod",
                "templateBody", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Manage link', 'Subscriber Manage Subscription', 'SMS', $3,
                   NOW(), NOW())"#,
    )
    .bind(template_id)
    .bind(seeded.project_id)
    .bind("Manage {{statusPageName}} \u{2192} {{manageSubscriptionUrl}}")
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriberNotificationTemplateStatusPage"
               ("_id", "version", "projectId", "statusPageId",
                "statusPageSubscriberNotificationTemplateId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(seeded.owned_page_id)
    .bind(template_id)
    .execute(&pool)
    .await?;
    manage_link(None).await?;
    let templated = settled_text_to(&pool, seeded.project_id, to, 3).await?;
    assert!(
        templated.sms_text.starts_with(&format!(
            "Manage {page_name} \u{2192} https://oneuptime.example.test/status-page/"
        )),
        "{}",
        templated.sms_text
    );
    assert!(templated.sms_text.contains("/update-subscription/"));
    Ok(())
}
