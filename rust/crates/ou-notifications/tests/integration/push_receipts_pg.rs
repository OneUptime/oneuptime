//! The receipts of the pushes to phones that Expo took (#17529), over PostgreSQL and with a
//! stand-in for the push relay: each push that goes out is asked about once it is due, by one
//! server alone, and again until what became of it is written down.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, CacheScript, LocalCacheBackend, ScriptAnswer,
    ValkeyCacheBackend,
};
use ou_db_pg::copied_values::{PgCopiedValues, COPIED_FROM_KEY};
use ou_db_pg::seal::Seal;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::another_try::AnotherTry;
use ou_notifications::push_receipts::{
    read_due_expo_push_receipts, ExpoPushReceiptQueue, ExpoReceiptSweepSummary,
    PendingExpoPushReceipt,
};
use ou_notifications::push_support::{build_expo_push_client, SinglePushDispatchResult};
use ou_notifications::sending_health::{
    record_server_sending_outcome, ServerSendingChannel, ServerSendingOutcome,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

use crate::router_support::{counted_fields, BoxError, OwnLedger};
use crate::telephony_support::{page_status, seed_page};

type TestResult = Result<(), BoxError>;

/// What a relay knows of the pushes it took.
#[derive(Debug, Default)]
struct Known {
    /// The pushes of each question for receipts.
    asked: Mutex<Vec<Vec<String>>>,
    /// Why a push did not reach its phone. The others did.
    refused: Mutex<HashMap<String, &'static str>>,
    /// The pushes Expo does not know the end of yet.
    under_way: Mutex<BTreeSet<String>>,
    is_down: AtomicBool,
    /// Held for writing, the relay answers nobody.
    answers: Arc<RwLock<()>>,
}

async fn receipts(
    State(known): State<Arc<Known>>,
    Json(question): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let pushes: Vec<String> = question["ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    known.asked.lock().push(pushes.clone());
    let _answers = known.answers.read().await;
    if known.is_down.load(Ordering::Relaxed) {
        let why = json!({ "message": "The relay is down." });
        return (StatusCode::SERVICE_UNAVAILABLE, Json(why));
    }
    let (refused, under_way) = (known.refused.lock(), known.under_way.lock());
    let ended = pushes.into_iter().filter(|push| !under_way.contains(push));
    let receipts: Map<String, Value> = ended
        .map(|push| {
            let receipt = match refused.get(&push) {
                Some(why) => json!({
                    "status": "error",
                    "message": format!("\"{}\" was not reached.", phone(&push)),
                    "details": { "error": why },
                }),
                None => json!({ "status": "ok" }),
            };
            (push, receipt)
        })
        .collect();
    (StatusCode::OK, Json(json!({ "receipts": receipts })))
}

struct Relay {
    /// Where pushes are posted to it.
    url: String,
    known: Arc<Known>,
    serving: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl Relay {
    async fn start() -> Result<Self, BoxError> {
        let known = Arc::new(Known::default());
        let app = Router::new()
            .fallback(post(receipts))
            .with_state(Arc::clone(&known));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!(
            "http://{}/api/notification/push-relay/send",
            listener.local_addr()?
        );
        let serving = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            url,
            known,
            serving,
        })
    }

    /// The receipt to read of a push to the iPhone of the same name, which the relay took at
    /// `sent_at`.
    fn took(&self, push: &str, sent_at: DateTime<Utc>) -> Result<PendingExpoPushReceipt, BoxError> {
        self.took_for("ios", push, sent_at)
    }

    /// The same for a phone of the kind `device_type`.
    fn took_for(
        &self,
        device_type: &str,
        push: &str,
        sent_at: DateTime<Utc>,
    ) -> Result<PendingExpoPushReceipt, BoxError> {
        let sent = SinglePushDispatchResult {
            accepted: true,
            provider_label: "OneUptime Push Relay",
            status_message: "Push notification sent.".to_owned(),
            ticket_id: Some(push.to_owned()),
            device_gone: false,
            via_relay: true,
            server_failure: None,
            error_code: None,
            another_try: AnotherTry::Never,
        };
        let client = build_expo_push_client(None, Some(&self.url));
        let phone = phone(push);
        let phone = (Some(device_type), phone.as_str());
        let receipt = PendingExpoPushReceipt::of(&sent, &client, phone, sent_at);
        Ok(receipt.ok_or("a push the relay took has a receipt")?)
    }

    /// Every push it was asked about, as often as it was.
    fn asked(&self) -> Vec<String> {
        self.known.asked.lock().iter().flatten().cloned().collect()
    }

    async fn until_asked(&self) -> TestResult {
        for _ in 0..200 {
            if !self.known.asked.lock().is_empty() {
                return Ok(());
            }
            tokio::time::sleep(StdDuration::from_millis(25)).await;
        }
        Err("the relay was not asked".into())
    }
}

fn phone(push: &str) -> String {
    format!("ExponentPushToken[{push}]")
}

/// A server's own cache, which needs a moment for each answer.
#[derive(Debug)]
struct OwnCache {
    cache: LocalCacheBackend,
    cannot_be_read: AtomicBool,
}

impl OwnCache {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cache: LocalCacheBackend::new(16),
            cannot_be_read: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl CacheBackend for OwnCache {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        tokio::time::sleep(StdDuration::from_millis(2)).await;
        if self.cannot_be_read.load(Ordering::Relaxed) {
            return Err(CacheError::Backend("it does not answer".to_owned()));
        }
        self.cache.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: StdDuration) -> Result<(), CacheError> {
        tokio::time::sleep(StdDuration::from_millis(2)).await;
        self.cache.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.delete(key).await
    }

    async fn run_script(
        &self,
        script: &CacheScript,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<ScriptAnswer, CacheError> {
        tokio::time::sleep(StdDuration::from_millis(2)).await;
        if self.cannot_be_read.load(Ordering::Relaxed) {
            return Err(CacheError::Backend("it does not answer".to_owned()));
        }
        self.cache.run_script(script, keys, args).await
    }
}

/// Where a server keeps the pushes to ask about: in its own cache, or in Valkey.
struct Kept {
    cache: Arc<dyn CacheBackend>,
    key: String,
}

impl Kept {
    fn queue(&self) -> ExpoPushReceiptQueue {
        ExpoPushReceiptQueue::new(Arc::clone(&self.cache)).with_key(&self.key)
    }
}

/// In Valkey, which only a test that has one gets.
async fn in_valkey() -> Result<Option<Kept>, BoxError> {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(None);
    };
    Ok(Some(Kept {
        cache: Arc::new(ValkeyCacheBackend::connect(&url).await?),
        key: format!("expo-push-receipts-test:{}", Uuid::new_v4()),
    }))
}

async fn each_place() -> Result<Vec<Kept>, BoxError> {
    let own = Kept {
        cache: OwnCache::new(),
        key: "expo-push-receipts-test".to_owned(),
    };
    Ok(std::iter::once(own).chain(in_valkey().await?).collect())
}

#[derive(Clone)]
struct Server {
    pool: PgPool,
    service: Arc<PgService>,
}

impl Server {
    async fn new() -> Result<Option<(ou_testkit::TestPgDatabase, Self)>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let executor = SqlxPgExecutor::new(pool.clone(), None);
        let service = PgService::new(Arc::new(executor), PgServiceConfig::default());
        let service = Arc::new(service);
        Ok(Some((database, Self { pool, service })))
    }

    /// Its job that reads the receipts which are due at `now`.
    async fn reads(
        &self,
        queue: &ExpoPushReceiptQueue,
        now: DateTime<Utc>,
    ) -> Result<ExpoReceiptSweepSummary, String> {
        read_due_expo_push_receipts(&self.pool, &self.service, queue, None, None, now).await
    }

    async fn run(&self, sql: &str) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The status of a push's log.
    async fn log_says(&self, log: Uuid) -> Result<Option<String>, BoxError> {
        let query = r#"SELECT "status" FROM "PushNotificationLog" WHERE "_id" = $1"#;
        Ok(sqlx::query_scalar(query)
            .bind(log)
            .fetch_one(&self.pool)
            .await?)
    }

    /// What the log of a push, or its page, says of its status in words.
    async fn words_on(&self, table: &str, row: Uuid) -> Result<Option<String>, BoxError> {
        let query = format!(r#"SELECT "statusMessage" FROM "{table}" WHERE "_id" = $1"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .bind(row)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn still_receives(&self, push: &str) -> Result<bool, BoxError> {
        let query = r#"SELECT "isVerified" FROM "UserPush" WHERE "deviceToken" = $1"#;
        let query = sqlx::query_scalar(query).bind(phone(push));
        Ok(query.fetch_one(&self.pool).await?)
    }
}

/// A page somebody got on their phone: what `took` says of it, with its log and its row.
struct PagedPhone {
    receipt: PendingExpoPushReceipt,
    log: Uuid,
    page: Uuid,
}

async fn paged(
    server: &Server,
    relay: &Relay,
    push: &str,
    at: DateTime<Utc>,
) -> Result<PagedPhone, BoxError> {
    let [project, user, page, log] = std::array::from_fn(|_| Uuid::new_v4());
    seed_page(&server.pool, project, user, page).await?;
    sqlx::query(
        r#"INSERT INTO "UserPush" ("projectId", "userId", "deviceToken", "deviceName", "deviceType", "isVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Phone', 'iOS', TRUE, $4, $4, 1)"#,
    )
    .bind(project)
    .bind(user)
    .bind(phone(push))
    .bind(at - Duration::days(1))
    .execute(&server.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PushNotificationLog" ("_id", "projectId", "title", "body", "deviceName", "deviceType", "status", "version")
           VALUES ($1, $2, 'Disk full', 'db-1 has no space left', 'Phone', 'iOS', 'Success', 1)"#,
    )
    .bind(log)
    .bind(project)
    .execute(&server.pool)
    .await?;
    let mut receipt = relay.took(push, at)?;
    receipt.push_log_id = Some(log);
    receipt.user_on_call_log_timeline_id = Some(page);
    receipt.project_id = Some(project);
    Ok(PagedPhone { receipt, log, page })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pushes_that_go_out_at_the_same_moment_are_all_asked_about() -> TestResult {
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    for kept in each_place().await? {
        let relay = Relay::start().await?;
        let sent_at = Utc::now();
        let mut noted = JoinSet::new();
        for push in 0..20 {
            let receipt = relay.took(&format!("push-{push}"), sent_at)?;
            let queue = kept.queue();
            noted.spawn(async move { queue.add(&[receipt]).await });
        }
        while let Some(noted) = noted.join_next().await {
            noted?;
        }

        // Expo asks for a quarter of an hour before the first question.
        let too_soon = server
            .reads(&kept.queue(), sent_at + Duration::minutes(14))
            .await?;
        assert_eq!(too_soon, ExpoReceiptSweepSummary::default());
        let read = server
            .reads(&kept.queue(), sent_at + Duration::minutes(15))
            .await?;
        assert_eq!((read.checked, read.delivered), (20, 20), "{}", kept.key);
        let asked: BTreeSet<String> = relay.asked().into_iter().collect();
        assert_eq!(asked.len(), 20, "{}", kept.key);
        // Each has been read, and is not asked about again.
        let done = server
            .reads(&kept.queue(), sent_at + Duration::hours(2))
            .await?;
        assert_eq!(done, ExpoReceiptSweepSummary::default());
    }
    Ok(())
}

#[tokio::test]
async fn a_push_that_goes_out_while_others_are_asked_about_is_not_forgotten() -> TestResult {
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    for kept in each_place().await? {
        let relay = Relay::start().await?;
        let sent_at = Utc::now();
        kept.queue().add(&[relay.took("first", sent_at)?]).await;

        let does_not_answer = Arc::clone(&relay.known.answers).write_owned().await;
        let (reader, queue) = (server.clone(), kept.queue());
        let reading =
            tokio::spawn(
                async move { reader.reads(&queue, sent_at + Duration::minutes(15)).await },
            );
        relay.until_asked().await?;
        let later = relay.took("later", sent_at + Duration::minutes(1))?;
        kept.queue().add(&[later]).await;
        drop(does_not_answer);
        assert_eq!(reading.await??.delivered, 1);

        let read = server
            .reads(&kept.queue(), sent_at + Duration::minutes(16))
            .await?;
        assert_eq!(read.delivered, 1, "{}", kept.key);
        assert_eq!(relay.asked(), ["first", "later"], "{}", kept.key);
    }
    Ok(())
}

#[tokio::test]
async fn nobody_is_asked_about_a_push_while_push_is_turned_off() -> TestResult {
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    for kept in each_place().await? {
        let relay = Relay::start().await?;
        let sent_at = Utc::now();
        let due = sent_at + Duration::minutes(15);
        kept.queue().add(&[relay.took("first", sent_at)?]).await;
        server
            .run(
                r#"INSERT INTO "GlobalConfig" ("_id", "version", "disablePushNotifications")
                   VALUES ('00000000-0000-0000-0000-000000000000', 1, TRUE)
                   ON CONFLICT ("_id") DO UPDATE SET "disablePushNotifications" = TRUE"#,
            )
            .await?;
        let read = server.reads(&kept.queue(), due).await?;
        assert_eq!(read, ExpoReceiptSweepSummary::default(), "{}", kept.key);
        assert!(relay.asked().is_empty(), "{}", kept.key);

        // It is asked about once push is on again.
        server
            .run(r#"UPDATE "GlobalConfig" SET "disablePushNotifications" = FALSE"#)
            .await?;
        assert_eq!(server.reads(&kept.queue(), due).await?.delivered, 1);
        assert_eq!(relay.asked(), ["first"], "{}", kept.key);
    }
    Ok(())
}

#[tokio::test]
async fn a_cache_that_does_not_answer_keeps_the_pushes_noted_before() -> TestResult {
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    let relay = Relay::start().await?;
    let cache = OwnCache::new();
    let queue = ExpoPushReceiptQueue::new(Arc::clone(&cache) as Arc<dyn CacheBackend>);
    let sent_at = Utc::now();
    let due = sent_at + Duration::minutes(15);
    queue
        .add(&[
            relay.took("first", sent_at)?,
            relay.took("second", sent_at)?,
        ])
        .await;

    cache.cannot_be_read.store(true, Ordering::Relaxed);
    // Whether this one arrives is not known then, and that is all.
    queue.add(&[relay.took("third", sent_at)?]).await;
    assert!(server.reads(&queue, due).await.is_err());

    cache.cannot_be_read.store(false, Ordering::Relaxed);
    assert_eq!(server.reads(&queue, due).await?.delivered, 2);
    assert_eq!(relay.asked(), ["first", "second"]);
    Ok(())
}

/// The phone of a page has no app any more: its receipt is read until the phone is marked and both
/// the push's log and the page say so, and it is counted once.
#[tokio::test]
async fn a_receipt_is_read_again_until_it_is_written_down() -> TestResult {
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    let ledger = OwnLedger::install().await?;
    let relay = Relay::start().await?;
    let cache = Kept {
        cache: OwnCache::new(),
        key: "expo-push-receipts-test".to_owned(),
    };
    let queue = cache.queue();
    server
        .run(
            r#"CREATE FUNCTION fail_for_a_moment() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'the disk is full'; END $$"#,
        )
        .await?;
    let sent_at = Utc::now();
    let tables = ["UserPush", "PushNotificationLog", "UserOnCallLogTimeline"];
    for (run, table) in tables.into_iter().enumerate() {
        let push = format!("push-{run}");
        relay
            .known
            .refused
            .lock()
            .insert(push.clone(), "DeviceNotRegistered");
        let sent_at = sent_at + Duration::hours(2 * i64::try_from(run)?);
        let phone = paged(&server, &relay, &push, sent_at).await?;
        queue.add(&[phone.receipt]).await;

        server
            .run(&format!(
                r#"CREATE TRIGGER failing BEFORE UPDATE ON "{table}"
                   FOR EACH ROW EXECUTE FUNCTION fail_for_a_moment()"#
            ))
            .await?;
        let first = server
            .reads(&queue, sent_at + Duration::minutes(15))
            .await?;
        server
            .run(&format!(r#"DROP TRIGGER failing ON "{table}""#))
            .await?;
        assert_eq!((first.errors, first.again), (1, 1), "{table}");

        // Twice as long after the push.
        let too_soon = server
            .reads(&queue, sent_at + Duration::minutes(29))
            .await?;
        assert_eq!(too_soon, ExpoReceiptSweepSummary::default(), "{table}");
        let second = server
            .reads(&queue, sent_at + Duration::minutes(30))
            .await?;
        assert_eq!((second.errors, second.again), (1, 0), "{table}");
        let log = server.log_says(phone.log).await?;
        assert_eq!(log.as_deref(), Some("Error"), "{table}");
        let page = page_status(&server.pool, phone.page).await?;
        assert_eq!(page.as_deref(), Some("Error"), "{table}");
        assert!(!server.still_receives(&push).await?, "{table}");
        let done = server.reads(&queue, sent_at + Duration::hours(1)).await?;
        assert_eq!(done, ExpoReceiptSweepSummary::default(), "{table}");
    }
    let Some(ledger) = ledger else {
        return Ok(());
    };
    let read = ledger.counted(3).await?;
    let counted: u64 = counted_fields(&read).iter().map(|(_, count)| count).sum();
    assert_eq!(counted, 3, "{:?}", counted_fields(&read));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_servers_that_ask_at_the_same_moment_ask_about_each_push_once() -> TestResult {
    const PUSHES: usize = 650;
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    let (Some(kept), Some(ledger)) = (in_valkey().await?, OwnLedger::install().await?) else {
        return Ok(());
    };
    let other = in_valkey().await?.ok_or("Valkey is gone")?;
    let queues = [
        kept.queue(),
        ExpoPushReceiptQueue::new(other.cache).with_key(&kept.key),
    ];
    let relay = Relay::start().await?;
    let sent_at = Utc::now();
    let receipts = (0..PUSHES).map(|push| relay.took(&format!("push-{push}"), sent_at));
    let receipts = receipts.collect::<Result<Vec<_>, _>>()?;
    queues[0].add(&receipts).await;

    let due = sent_at + Duration::minutes(15);
    let (first, second) =
        tokio::try_join!(server.reads(&queues[0], due), server.reads(&queues[1], due))?;
    assert_eq!(first.checked + second.checked, PUSHES);
    let asked = relay.asked();
    let each: BTreeSet<&String> = asked.iter().collect();
    assert_eq!((asked.len(), each.len()), (PUSHES, PUSHES));
    let read = ledger.counted(u64::try_from(PUSHES)?).await?;
    let counted: u64 = counted_fields(&read).iter().map(|(_, count)| count).sum();
    assert_eq!(counted, u64::try_from(PUSHES)?);
    Ok(())
}

/// What each receipt says is written where it belongs, and the pushes without one yet are asked
/// about again.
#[tokio::test]
async fn what_became_of_each_push_is_written_down() -> TestResult {
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    server
        .run(&format!(
            r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ('{}', 1)
               ON CONFLICT ("_id") DO NOTHING"#,
            Uuid::nil()
        ))
        .await?;
    let relay = Relay::start().await?;
    let queue = ExpoPushReceiptQueue::new(OwnCache::new());
    let now = Utc::now();
    let sent_at = now - Duration::minutes(20);
    let delivered = paged(&server, &relay, "delivered", sent_at).await?;
    let gone = paged(&server, &relay, "gone", sent_at).await?;
    // Another push to this phone has said so before.
    let known_as_gone = paged(&server, &relay, "known-as-gone", sent_at).await?;
    sqlx::query(r#"UPDATE "UserPush" SET "isVerified" = FALSE WHERE "deviceToken" = $1"#)
        .bind(phone("known-as-gone"))
        .execute(&server.pool)
        .await?;
    let badly_signed = paged(&server, &relay, "badly-signed", sent_at).await?;
    // Its phone was registered again after the push went out.
    let is_back = paged(&server, &relay, "is-back", sent_at).await?;
    sqlx::query(r#"UPDATE "UserPush" SET "updatedAt" = $1 WHERE "deviceToken" = $2"#)
        .bind(now)
        .bind(phone("is-back"))
        .execute(&server.pool)
        .await?;
    {
        let mut refused = relay.known.refused.lock();
        refused.insert("gone".to_owned(), "DeviceNotRegistered");
        refused.insert("known-as-gone".to_owned(), "DeviceNotRegistered");
        refused.insert("badly-signed".to_owned(), "InvalidCredentials");
        refused.insert("is-back".to_owned(), "DeviceNotRegistered");
        relay.known.under_way.lock().insert("under-way".to_owned());
    }
    let is_gone = "Push notification not delivered. Expo says this device is no longer registered for push notifications (DeviceNotRegistered): the mobile app was removed from it, or its push token is no longer valid. The device is marked as not receiving notifications; open the mobile app on it to register it again.";
    let written = [
        (delivered.log, delivered.page, None),
        (gone.log, gone.page, Some(is_gone)),
        (known_as_gone.log, known_as_gone.page, Some(is_gone)),
        // In Expo's words, without the phone's push token.
        (
            badly_signed.log,
            badly_signed.page,
            Some("Push notification not delivered. Expo could not deliver it to the device (InvalidCredentials): \"[push token]\" was not reached."),
        ),
        (
            is_back.log,
            is_back.page,
            Some("Push notification not delivered. Expo said this device was not registered for push notifications when it was sent (DeviceNotRegistered). The mobile app has registered the device again since then, so it still receives notifications."),
        ),
    ];
    queue
        .add(&[
            delivered.receipt,
            gone.receipt,
            known_as_gone.receipt,
            badly_signed.receipt,
            is_back.receipt,
            relay.took("under-way", sent_at)?,
            relay.took("just-sent", now)?,
            // Expo has deleted what it knew of this one.
            relay.took("yesterday-s", now - Duration::hours(30))?,
        ])
        .await;

    let read = server.reads(&queue, now).await?;
    assert_eq!(
        read,
        ExpoReceiptSweepSummary {
            checked: 5,
            delivered: 1,
            errors: 4,
            devices_unverified: 1,
            again: 1,
        }
    );
    for (log, page, why) in written {
        let (says, on_page) = match why {
            Some(_) => ("Error", "Error"),
            None => ("Success", "Sent"),
        };
        assert_eq!(server.log_says(log).await?.as_deref(), Some(says));
        let status = page_status(&server.pool, page).await?;
        assert_eq!(status.as_deref(), Some(on_page));
        if why.is_some() {
            for (table, row) in [
                ("PushNotificationLog", log),
                ("UserOnCallLogTimeline", page),
            ] {
                let words = server.words_on(table, row).await?;
                assert_eq!(words.as_deref(), why, "{table}");
            }
        }
    }
    for (push, receives) in [
        ("delivered", true),
        ("gone", false),
        ("known-as-gone", false),
        ("badly-signed", true),
        ("is-back", true),
    ] {
        assert_eq!(server.still_receives(push).await?, receives, "{push}");
    }
    // The server's own pushes cannot go out with such credentials.
    let health: Option<Value> =
        sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig""#)
            .fetch_one(&server.pool)
            .await?;
    let health = health.unwrap_or_default().to_string();
    assert!(health.contains("InvalidCredentials"), "{health}");

    // The relay does not answer: both that are left are asked about again.
    relay.known.is_down.store(true, Ordering::Relaxed);
    let read = server.reads(&queue, now + Duration::minutes(15)).await?;
    assert_eq!((read.checked, read.again), (0, 2));
    relay.known.is_down.store(false, Ordering::Relaxed);
    relay.known.under_way.lock().clear();
    let read = server.reads(&queue, now + Duration::hours(2)).await?;
    assert_eq!((read.delivered, read.again), (2, 0));
    assert!(!relay.asked().contains(&"yesterday-s".to_owned()));
    Ok(())
}

/// Expo takes every push while Apple refuses the credentials they are signed with. That is over
/// with the first one that reaches an iPhone: neither one that was taken nor one that reached an
/// Android phone says anything of it.
#[tokio::test]
async fn refused_credentials_are_over_with_a_push_that_reaches_that_kind_of_phone() -> TestResult {
    let Some((_database, server)) = Server::new().await? else {
        return Ok(());
    };
    server
        .run(&format!(
            r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ('{}', 1)
               ON CONFLICT ("_id") DO NOTHING"#,
            Uuid::nil()
        ))
        .await?;
    let relay = Relay::start().await?;
    let queue = ExpoPushReceiptQueue::new(OwnCache::new());
    {
        let mut refused = relay.known.refused.lock();
        refused.insert("refused".to_owned(), "InvalidCredentials");
        refused.insert("gone".to_owned(), "DeviceNotRegistered");
    }
    let first = Utc::now() - Duration::hours(3);
    let mut failing_since = None;
    for (minutes, device_type, push, is_failing) in [
        // A phone without the app is that phone's.
        (0, "ios", "gone", false),
        (20, "ios", "refused", true),
        (40, "android", "to-android", true),
        (60, "ios", "to-an-iphone", false),
    ] {
        let sent_at = first + Duration::minutes(minutes);
        let taken = ServerSendingOutcome::success(ServerSendingChannel::Push);
        record_server_sending_outcome(&server.pool, &taken).await?;
        queue
            .add(&[relay.took_for(device_type, push, sent_at)?])
            .await;
        let read = server
            .reads(&queue, sent_at + Duration::minutes(15))
            .await?;
        assert_eq!(read.checked, 1, "{push}");
        let health: Value =
            sqlx::query_scalar(r#"SELECT "serverSendingHealth" -> 'push' FROM "GlobalConfig""#)
                .fetch_one(&server.pool)
                .await?;
        let since = health["deliveryFailingSince"].as_str().map(str::to_owned);
        assert_eq!(since.is_some(), is_failing, "{push}: {health}");
        if is_failing {
            assert_eq!(*failing_since.get_or_insert(since.clone()), since);
            let why = "Apple or Google refused the push credentials of the OneUptime push relay \
                 (InvalidCredentials). Contact OneUptime support.";
            assert_eq!(health["lastDeliveryFailure"], why, "{push}");
        }
        assert!(health["lastSucceededAt"].is_string(), "{push}: {health}");
    }
    Ok(())
}

/// What the Node release noted before the update is read as well.
#[tokio::test]
async fn a_push_that_went_out_before_the_update_is_asked_about() -> TestResult {
    let (Some((_database, server)), Some(kept)) = (Server::new().await?, in_valkey().await?) else {
        return Ok(());
    };
    let relay = Relay::start().await?;
    relay
        .known
        .refused
        .lock()
        .insert("from-node".to_owned(), "DeviceNotRegistered");
    let sent_at = Utc::now() - Duration::minutes(20);
    let phone = paged(&server, &relay, "from-node", sent_at).await?;
    let noted = json!({
        "receiptId": "from-node", "deviceToken": self::phone("from-node"), "via": "relay",
        "sentAt": sent_at.timestamp_millis(), "attempts": 0,
        "pushNotificationLogId": phone.log, "userOnCallLogTimelineId": phone.page,
        "projectId": phone.receipt.project_id,
    });
    let valkey = kept.cache.as_valkey().ok_or("no Valkey")?;
    let due = (sent_at + Duration::minutes(15)).timestamp_millis();
    let ttl = StdDuration::from_secs(600);
    valkey
        .sorted_add_kept(&kept.key, &[(due, noted.to_string())], 0, 10, ttl)
        .await?;

    // Node did not say through which relay it went: the one that is set.
    let read = read_due_expo_push_receipts(
        &server.pool,
        &server.service,
        &kept.queue(),
        None,
        Some(&relay.url),
        Utc::now(),
    )
    .await?;
    assert_eq!((read.errors, read.again), (1, 0));
    let page = page_status(&server.pool, phone.page).await?;
    assert_eq!(page.as_deref(), Some("Error"));
    Ok(())
}

/// Switching between no-Valkey (`LocalCacheBackend`) and Valkey (`ValkeyCacheBackend`) through
/// PostgreSQL's `PgCopiedValues` keeps pending Expo push receipts in sorted-set form without
/// `WRONGTYPE`, and an idle sweep without Valkey writes no empty key (#21369).
#[tokio::test]
async fn switching_between_no_valkey_and_valkey_keeps_pending_receipts_without_wrongtype(
) -> TestResult {
    let (Some((_database, server)), Some(kept)) = (Server::new().await?, in_valkey().await?) else {
        return Ok(());
    };
    let valkey = kept.cache.as_valkey().ok_or("no Valkey")?;
    let relay = Relay::start().await?;
    let copies = PgCopiedValues::new(server.pool.clone());
    let seal = Seal::new("push-receipts-handoff", None);
    let key = kept.key.clone();
    let hour = StdDuration::from_secs(3600);
    valkey
        .set_if_absent(COPIED_FROM_KEY, Uuid::new_v4().to_string(), hour)
        .await?;

    // 1. Idle sweep without Valkey leaves no key in the local cache or PostgreSQL copy, so
    //    handing over to Valkey and running CheckExpoPushReceipts produces no WRONGTYPE.
    let local = Arc::new(LocalCacheBackend::new(100).with_a_copy_of(["expo-push-receipts-test:"]));
    let local_queue =
        ExpoPushReceiptQueue::new(Arc::clone(&local) as Arc<dyn CacheBackend>).with_key(&key);
    let idle = server.reads(&local_queue, Utc::now()).await?;
    assert_eq!(idle, ExpoReceiptSweepSummary::default());
    let changed = local.changed();
    assert!(changed.is_empty(), "idle sweep must not create a key");
    copies.write(&changed).await?;
    let (_, handed_over) = copies.go_on_in(valkey, &seal).await?;
    assert_eq!(handed_over, 0);
    let valkey_queue = kept.queue();
    assert_eq!(
        server.reads(&valkey_queue, Utc::now()).await?,
        ExpoReceiptSweepSummary::default()
    );

    // 2. Non-empty pending receipt on local cache -> PostgreSQL copy -> Valkey -> sweep succeeds.
    let sent_at = Utc::now() - Duration::minutes(20);
    let first = paged(&server, &relay, "local-to-valkey", sent_at).await?;
    local_queue.add(&[first.receipt]).await;
    let changed = local.changed();
    assert_eq!(changed.len(), 1);
    copies.write(&changed).await?;
    copies.is_of_no_valkey().await?;
    let (_, handed_over) = copies.go_on_in(valkey, &seal).await?;
    assert_eq!(handed_over, 1);
    let read = server.reads(&valkey_queue, Utc::now()).await?;
    assert_eq!((read.checked, read.delivered, read.errors), (1, 1, 0));
    assert_eq!(relay.asked(), ["local-to-valkey"]);

    // 3. Reverse direction: Valkey -> PostgreSQL copy -> local cache -> sweep succeeds.
    let second = paged(&server, &relay, "valkey-to-local", sent_at).await?;
    valkey_queue.add(&[second.receipt]).await;
    let from_valkey = valkey.copied(vec![key.clone()]).await?;
    assert_eq!(from_valkey.len(), 1);
    copies.write(&from_valkey).await?;
    let next_local =
        Arc::new(LocalCacheBackend::new(100).with_a_copy_of(["expo-push-receipts-test:"]));
    assert!(next_local.take_back(copies.read().await?) >= 1);
    let next_local_queue =
        ExpoPushReceiptQueue::new(Arc::clone(&next_local) as Arc<dyn CacheBackend>).with_key(&key);
    let read = server.reads(&next_local_queue, Utc::now()).await?;
    assert_eq!((read.checked, read.delivered, read.errors), (1, 1, 0));
    assert_eq!(relay.asked(), ["local-to-valkey", "valkey-to-local"]);

    valkey.delete(&key).await?;
    Ok(())
}
