//! `SecurityEvents:ForwardSecurityEvents` and what a SIEM does not take, on the test PostgreSQL
//! and ClickHouse (#18737): an event Splunk refuses is said on the destination and sent again, a
//! Splunk that refuses every event or the token keeps them all, what arrived more than a day
//! before it could be sent or after it happened is said, and nothing Splunk took is sent to it
//! twice. What arrives while the destination is turned off is neither sent nor said, and what had
//! to be sent before it was is one of the two (#20569).

use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike as _, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_domain_platform::security_arrivals::iso;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_event_forward::forward_security_events;
use ou_domain_platform::security_event_forward::send::{
    DestinationAnswer, DestinationRequest, DestinationTransport,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::ops::Range;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The emails sent.
#[derive(Debug, Clone, Default)]
struct Mailbox(Arc<Mutex<Vec<EmailMessage>>>);

#[async_trait]
impl MailTransport for Mailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Mailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// What a Splunk does with what it is sent.
#[derive(Debug, Clone, Copy)]
enum Mood {
    Takes,
    /// Refuses a request that holds one of these events.
    Refuses(fn(i64) -> bool),
    RefusesTheToken,
}

/// A Splunk, and the numbers of the events it took.
#[derive(Debug)]
struct Splunk {
    mood: Mutex<Mood>,
    taken: Mutex<Vec<i64>>,
    requests: Mutex<usize>,
    /// Where the destination's place is kept, when it is watched: the last event behind it as each
    /// request came.
    watched: Option<(PgPool, Mutex<Vec<String>>)>,
}

impl Splunk {
    fn that(mood: Mood) -> Self {
        Self {
            mood: Mutex::new(mood),
            taken: Mutex::default(),
            requests: Mutex::default(),
            watched: None,
        }
    }

    fn now(&self, mood: Mood) {
        *self.mood.lock() = mood;
    }

    fn taken_in_order(&self) -> Vec<i64> {
        let mut taken = self.taken.lock().clone();
        taken.sort_unstable();
        taken
    }
}

#[async_trait]
impl DestinationTransport for Splunk {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        *self.requests.lock() += 1;
        if let Some((pool, places)) = &self.watched {
            let place: Option<String> = sqlx::query_scalar(
                r#"SELECT "lastSendResult"->>'partialWindowLastId' FROM "SecurityEventDestination""#,
            )
            .fetch_one(pool)
            .await
            .map_err(|error| error.to_string())?;
            places.lock().push(place.unwrap_or_default());
        }
        let events: Vec<i64> = request
            .body
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|line| line["event"]["message"].as_str()?.parse().ok())
            .collect();
        let (status, body) = match *self.mood.lock() {
            Mood::RefusesTheToken => (403, json!({ "text": "Invalid token", "code": 4 })),
            Mood::Refuses(refuses) if events.iter().any(|event| refuses(*event)) => {
                (400, json!({ "text": "Invalid data format", "code": 6 }))
            }
            _ => {
                self.taken.lock().extend(events);
                (200, json!({ "text": "Success", "code": 0 }))
            }
        };
        Ok(DestinationAnswer {
            status,
            body: body.to_string(),
        })
    }
}

/// A Splunk beside which somebody turns the destination off and on again as it is sent events.
#[derive(Debug)]
struct SwitchedMeanwhile<'a> {
    splunk: &'a Splunk,
    world: &'a World,
}

#[async_trait]
impl DestinationTransport for SwitchedMeanwhile<'_> {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        for is_on in [false, true] {
            let saved = self.world.save(is_on).await;
            saved.map_err(|error| error.to_string())?;
        }
        self.splunk.post(request).await
    }
}

/// A project with a Security Admin whose events go to a Splunk.
#[derive(Debug)]
struct World {
    pool: PgPool,
    ch: ClickHouseClient,
    deps: ExecutorDeps,
    mailbox: Mailbox,
    project: Uuid,
    /// Up to when its events were sent.
    cursor: DateTime<Utc>,
}

impl World {
    async fn new(pool: PgPool, ch: ClickHouseClient) -> TestResult<Self> {
        let [project, team, user, destination] = [(); 4].map(|()| Uuid::new_v4());
        for (statement, ids) in [
            (
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
                vec![project],
            ),
            (
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, 'Security', 'security')"#,
                vec![team, project],
            ),
            (
                r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
                   VALUES (1, $1, $2, 'SecurityAdmin', 'All', FALSE)"#,
                vec![project, team],
            ),
            (
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
                   VALUES ($1, 1, 'Maya', 'maya@example.com', 'maya', TRUE)"#,
                vec![user],
            ),
            (
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, $1, $2, $3, TRUE)"#,
                vec![project, team, user],
            ),
            (
                r#"INSERT INTO "SecurityEventDestination" ("_id", "version", "projectId", "name",
                       "provider", "config", "secrets", "sendScope", "isEnabled", "createdByActorType")
                   VALUES ($1, 1, $2, 'Our Splunk', 'splunk',
                       '{"hecUrl":"https://splunk.example.com:8088"}', '{"hecToken":"made-up"}',
                       'all-events', TRUE, 'System')"#,
                vec![destination, project],
            ),
            (
                r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
                   VALUES ($1, 1, 'Custom SMTP', 'smtp.example.com', 587, 'security@example.com', 'OneUptime')
                   ON CONFLICT ("_id") DO UPDATE SET
                       "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
                       "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                       "smtpFromName" = EXCLUDED."smtpFromName""#,
                vec![Uuid::nil()],
            ),
        ] {
            let mut insert = sqlx::query(statement);
            for id in ids {
                insert = insert.bind(id);
            }
            insert.execute(&pool).await?;
        }
        let mut hooks = PgHookRegistry::new();
        let hook_deps = SecurityDataHookDeps::new(Some(pool.clone()), None);
        register_model_hooks(&mut hooks, &hook_deps)?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: "forward-refused-test-encryption-secret".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let mailbox = Mailbox::default();
        let mail = MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(mailbox.clone()),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://oneuptime.example.com/admin".to_string(),
        );
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(pool.clone(), service, cache)
            .with_clickhouse(ch.clone())
            .with_mail_service(Arc::new(mail));
        let world = Self {
            pool,
            ch,
            deps,
            mailbox,
            project,
            cursor: Utc::now() - Duration::minutes(6),
        };
        world.sent_up_to(world.cursor, Utc::now()).await?;
        Ok(world)
    }

    /// The last run, at `last_attempt_at`, sent what arrived until `cursor`.
    async fn sent_up_to(
        &self,
        cursor: DateTime<Utc>,
        last_attempt_at: DateTime<Utc>,
    ) -> TestResult {
        sqlx::query(
            r#"UPDATE "SecurityEventDestination"
               SET "cursor" = $1, "lastAttemptAt" = $2, "updatedAt" = $2"#,
        )
        .bind(iso(cursor))
        .bind(last_attempt_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Somebody saves the destination with its switch on or off.
    async fn save(&self, is_on: bool) -> TestResult {
        let table = find_table("SecurityEventDestination").ok_or("no SecurityEventDestination")?;
        let of = |entries: Value| entries.as_object().cloned().unwrap_or_default();
        let update = UpdateBy::new(
            of(json!({ "projectId": self.project.to_string() })),
            of(json!({ "isEnabled": is_on })),
            InteractionProps::root(),
        );
        self.deps.service.update_by(table, update).await?;
        Ok(())
    }

    /// Somebody turned the destination off at one time, and on again at another.
    async fn was_off(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> TestResult {
        for (is_on, end, at) in [(false, "from", from), (true, "to", to)] {
            self.save(is_on).await?;
            // The save goes by the clock, which a test does not wait for.
            sqlx::query(
                r#"UPDATE "SecurityEventDestination"
                   SET "lastSendResult" = jsonb_set("lastSendResult", $1, to_jsonb($2::text))"#,
            )
            .bind(["turnedOff", "-1", end].map(str::to_string).to_vec())
            .bind(iso(at))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// The events `numbers` arrive from `at` on, a quarter of a second after each other.
    async fn arrive_from(&self, at: DateTime<Utc>, numbers: Range<i64>) -> TestResult {
        self.arrive_late(Duration::zero(), at, numbers).await
    }

    /// The same, of events that happened `before` they arrive.
    async fn arrive_late(
        &self,
        before: Duration,
        at: DateTime<Utc>,
        numbers: Range<i64>,
    ) -> TestResult {
        let mut rows = String::new();
        for (place, number) in numbers.enumerate() {
            let at = at + Duration::milliseconds(250 * place as i64);
            let row = json!({
                "_id": format!("{number:08}-0000-7000-8000-000000000000"),
                "projectId": self.project,
                "time": format_clickhouse_datetime64(at - before),
                "createdAt": format_clickhouse_datetime(at),
                "retentionDate": format_clickhouse_datetime(at + Duration::days(30)),
                "eventUid": number.to_string(),
                "categoryUid": 3,
                "classUid": 3002,
                "className": "Authentication",
                "message": number.to_string(),
                "productName": "SSH",
            });
            rows.push_str(&format!("{row}\n"));
        }
        self.ch
            .insert_json_each_row_bytes("SecurityEventItemV1", rows.as_bytes())
            .await?;
        Ok(())
    }

    /// The events `numbers` arrived after the last run.
    async fn arrive(&self, numbers: Range<i64>) -> TestResult {
        let at = self.cursor + Duration::seconds(5);
        self.arrive_from(at, numbers).await
    }

    /// A run: how many events were taken and refused, and whether the destination fails.
    async fn run(&self, splunk: &dyn DestinationTransport) -> TestResult<(u64, u64, bool)> {
        let budget = std::time::Duration::from_secs(60);
        let run = forward_security_events(&self.deps, splunk, budget).await?;
        assert_eq!(run.destinations, 1);
        Ok((run.sent, run.rejected, run.failed > 0))
    }

    /// What the destination says: its last error, empty when it has none, and its last result.
    async fn says(&self) -> TestResult<(String, Value)> {
        let (error, result): (Option<String>, Value) = sqlx::query_as(
            r#"SELECT "lastError", "lastSendResult" FROM "SecurityEventDestination""#,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok((error.unwrap_or_default(), result))
    }

    /// Two hours pass for what the destination's last result keeps.
    async fn two_hours_pass(&self) -> TestResult {
        let (_, mut result) = self.says().await?;
        let before = |at: &mut Value| {
            let time: Option<DateTime<Utc>> = at.as_str().and_then(|at| at.parse().ok());
            if let Some(time) = time {
                *at = json!(iso(time - Duration::hours(2)));
            }
        };
        if let Some(since) = result.get_mut("failingSince") {
            before(since);
        }
        for event in result["waiting"].as_array_mut().into_iter().flatten() {
            before(&mut event["refusedAt"]);
            before(&mut event["againAt"]);
        }
        sqlx::query(r#"UPDATE "SecurityEventDestination" SET "lastSendResult" = $1"#)
            .bind(result)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn an_event_splunk_refuses_is_said_and_sent_again_until_it_is_taken() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    world.arrive(0..5).await?;
    let splunk = Splunk::that(Mood::Refuses(|event| event == 2));
    assert_eq!(world.run(&splunk).await?, (4, 1, false));
    let (said, result) = world.says().await?;
    assert!(said.starts_with("Splunk refused 1 event at "), "{said}");
    assert!(said.contains(r#"It is "2", which arrived at "#), "{said}");
    assert!(said.contains("(HTTP 400, Invalid data format)"), "{said}");
    assert_eq!(
        (&result["failure"], &result["notSent"]),
        (&json!(""), &json!(1))
    );

    // The next run, which works, says it as well.
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(world.says().await?.0, said);
    // It is sent again when its time comes, and waits longer when it is refused again.
    world.two_hours_pass().await?;
    assert_eq!(world.run(&splunk).await?, (0, 1, false));
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    // Somebody puts Splunk right.
    splunk.now(Mood::Takes);
    world.two_hours_pass().await?;
    assert_eq!(world.run(&splunk).await?, (1, 0, false));
    let (said, result) = world.says().await?;
    assert_eq!((said.as_str(), &result["notSent"]), ("", &json!(0)));
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(*splunk.taken.lock(), [0, 1, 3, 4, 2]);
    assert_eq!(world.mailbox.0.lock().len(), 0);
    Ok(())
}

/// The only event of a quiet project is refused for what it is: the destination names it, and
/// nobody is told that Splunk takes none until it has refused several.
#[tokio::test]
async fn one_refused_event_of_a_quiet_project_does_not_fail_the_destination() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    world.arrive(0..1).await?;
    let splunk = Splunk::that(Mood::Refuses(|_| true));
    assert_eq!(world.run(&splunk).await?, (0, 1, false));
    let (said, result) = world.says().await?;
    assert!(said.starts_with("Splunk refused 1 event at "), "{said}");
    assert!(
        said.contains(r#"for up to 7 days. It is "0", which arrived at "#),
        "{said}"
    );
    assert_eq!(
        (&result["failure"], &result["notSent"]),
        (&json!(""), &json!(1))
    );
    for _ in 0..2 {
        world.two_hours_pass().await?;
        assert_eq!(world.run(&splunk).await?, (0, 1, false));
    }
    assert_eq!(world.mailbox.0.lock().len(), 0);

    let later = world.cursor + Duration::minutes(1);
    world.sent_up_to(later, Utc::now()).await?;
    world
        .arrive_from(later + Duration::seconds(5), 1..5)
        .await?;
    assert_eq!(world.run(&splunk).await?, (0, 4, true));
    let (said, _) = world.says().await?;
    assert!(
        said.starts_with("Splunk has refused every event since "),
        "{said}"
    );
    world.two_hours_pass().await?;
    assert_eq!(world.run(&splunk).await?, (0, 5, true));
    assert_eq!(world.mailbox.0.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_splunk_that_refuses_every_event_gets_them_all_once_it_takes_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    world.arrive(0..120).await?;
    let splunk = Splunk::that(Mood::Refuses(|_| true));
    let (sent, _, is_failing) = world.run(&splunk).await?;
    assert_eq!((sent, is_failing), (0, true));
    let (said, result) = world.says().await?;
    assert!(
        said.starts_with("Splunk has refused every event since "),
        "{said}"
    );
    assert_eq!(result["failure"], json!(said));
    assert_eq!(result["waiting"].as_array().map(Vec::len), Some(50));

    // While it does, it is asked with a few of the next events only.
    let requests = *splunk.requests.lock();
    assert_eq!(world.run(&splunk).await?, (0, 5, true));
    assert_eq!(*splunk.requests.lock() - requests, 9);
    assert_eq!(world.says().await?.0, said);

    splunk.now(Mood::Takes);
    assert_eq!(world.run(&splunk).await?, (120, 0, false));
    let (said, result) = world.says().await?;
    assert_eq!((said.as_str(), &result["notSent"]), ("", &json!(0)));
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(splunk.taken_in_order(), Vec::from_iter(0..120));
    Ok(())
}

/// One source whose events Splunk cannot take does not hold up the others.
#[tokio::test]
async fn a_long_row_of_refused_events_holds_up_none_behind_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    world.arrive(0..200).await?;
    let splunk = Splunk::that(Mood::Refuses(|event| (10..100).contains(&event)));
    let (sent, _, is_failing) = world.run(&splunk).await?;
    assert_eq!((sent, is_failing), (110, false));
    assert_eq!(
        splunk.taken_in_order(),
        Vec::from_iter((0..10).chain(100..200))
    );
    let (said, result) = world.says().await?;
    assert!(said.starts_with("Splunk refused 90 events, "), "{said}");
    assert_eq!(result["notSent"], json!(90));
    Ok(())
}

#[tokio::test]
async fn a_refused_token_keeps_every_event_and_the_owners_are_told_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    world.arrive(0..3).await?;
    let splunk = Splunk::that(Mood::RefusesTheToken);
    assert_eq!(world.run(&splunk).await?, (0, 0, true));
    let (said, result) = world.says().await?;
    assert!(said.starts_with("Splunk refused the HEC token"), "{said}");
    assert_eq!(
        (&result["failure"], &result["notSent"]),
        (&json!(said), &json!(0))
    );
    assert_eq!(world.mailbox.0.lock().len(), 0);

    world.two_hours_pass().await?;
    for _ in 0..2 {
        assert_eq!(world.run(&splunk).await?, (0, 0, true));
    }
    let told: Vec<(String, String)> = std::mem::take(&mut *world.mailbox.0.lock())
        .into_iter()
        .map(|email| (email.to, email.subject))
        .collect();
    let subject = "Security events no longer reach Our Splunk".to_string();
    assert_eq!(told, [("maya@example.com".to_string(), subject)]);

    splunk.now(Mood::Takes);
    assert_eq!(world.run(&splunk).await?, (3, 0, false));
    assert_eq!(world.says().await?.0, "");
    assert_eq!(*splunk.taken.lock(), [0, 1, 2]);
    Ok(())
}

#[tokio::test]
async fn what_arrived_more_than_a_day_ago_is_said_unless_the_destination_was_off() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    let now = Utc::now();
    let old = now - Duration::hours(30) - Duration::seconds(i64::from(now.second()));
    world.arrive_from(old, 0..2).await?;
    world
        .arrive_from(now - Duration::minutes(22 * 60 + 30), 2..4)
        .await?;
    let splunk = Splunk::that(Mood::Takes);
    world
        .sent_up_to(old - Duration::hours(1), now - Duration::minutes(1))
        .await?;
    // A run covers an hour.
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(world.run(&splunk).await?, (2, 0, false));
    let (said, result) = world.says().await?;
    let moment = old.format("%Y-%m-%d %H:%M UTC");
    assert_eq!(
        said,
        format!("Not sent: 2 events that arrived from {moment} to {moment}. OneUptime sends what arrived within the last day.")
    );
    assert_eq!(
        (&result["failure"], &result["notSent"]),
        (&json!(""), &json!(2))
    );
    assert_eq!(*splunk.taken.lock(), [2, 3]);

    // It was turned off then, and somebody has just turned it on.
    sqlx::query(r#"UPDATE "SecurityEventDestination" SET "lastSendResult" = NULL"#)
        .execute(&world.pool)
        .await?;
    let turned_off = old - Duration::minutes(59);
    world
        .sent_up_to(old - Duration::hours(1), turned_off)
        .await?;
    world.was_off(turned_off, Utc::now()).await?;
    world.run(&splunk).await?;
    let (said, result) = world.says().await?;
    assert_eq!(said, "");
    assert_eq!(result["skippedBacklog"], json!(true));
    Ok(())
}

/// The last run could not send what arrived just before somebody turned the destination off, for
/// two hours.
#[tokio::test]
async fn what_arrives_while_a_destination_is_off_is_neither_sent_nor_said() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    let now = Utc::now();
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    world.sent_up_to(ago(140), ago(131)).await?;
    for (minutes, numbers) in [(135, 0..2), (60, 2..4), (5, 4..6)] {
        world.arrive_from(ago(minutes), numbers).await?;
    }
    world.was_off(ago(130), ago(10)).await?;
    let splunk = Splunk::that(Mood::Takes);
    assert_eq!(world.run(&splunk).await?, (4, 0, false));
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(*splunk.taken.lock(), [0, 1, 4, 5]);
    let (said, result) = world.says().await?;
    assert_eq!(said, "");
    assert_eq!(
        [&result["notSent"], &result["turnedOff"]],
        [&json!(0), &json!([])]
    );
    Ok(())
}

/// It was off for three days. What waited to be sent when it was turned off is too old by now,
/// and is all it says that it was not sent.
#[tokio::test]
async fn a_destination_that_was_off_for_days_says_what_waited_from_before() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    let now = Utc::now();
    let before = now - Duration::days(3) - Duration::seconds(i64::from(now.second()));
    let turned_off = before + Duration::minutes(5);
    world
        .sent_up_to(before - Duration::minutes(10), turned_off)
        .await?;
    for (at, numbers) in [
        (before, 0..2),
        (now - Duration::days(2), 2..4),
        (now - Duration::hours(1), 4..6),
        (now - Duration::minutes(5), 6..8),
    ] {
        world.arrive_from(at, numbers).await?;
    }
    let on_again = now - Duration::minutes(10);
    world.was_off(turned_off, on_again).await?;
    let splunk = Splunk::that(Mood::Takes);
    assert_eq!(world.run(&splunk).await?, (2, 0, false));
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(*splunk.taken.lock(), [6, 7]);
    let (said, result) = world.says().await?;
    let moment = before.format("%Y-%m-%d %H:%M UTC");
    assert_eq!(
        said,
        format!("Not sent: 2 events that arrived from {moment} to {moment}. OneUptime sends what arrived within the last day.")
    );
    assert_eq!(result["notSent"], json!(2));
    Ok(())
}

/// OneUptime was away for hours, and the destination is saved again and again, as its form sends
/// the switch each time.
#[tokio::test]
async fn a_destination_that_stays_on_is_sent_everything() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    let now = Utc::now();
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    world.sent_up_to(ago(180), ago(180)).await?;
    for (minutes, numbers) in [(170, 0..2), (90, 2..4), (5, 4..6)] {
        world.arrive_from(ago(minutes), numbers).await?;
    }
    let splunk = Splunk::that(Mood::Takes);
    // A run covers an hour.
    for _ in 0..4 {
        world.save(true).await?;
        world.run(&splunk).await?;
    }
    assert_eq!(*splunk.taken.lock(), Vec::from_iter(0..6));
    assert_eq!(world.says().await?.0, "");
    Ok(())
}

/// What a run writes of its place and at its end leaves what a save notes beside it.
#[tokio::test]
async fn a_destination_turned_off_while_a_run_sends_still_says_when() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    // Three requests, and the place is written before the last of them.
    world.arrive(0..1100).await?;
    let splunk = Splunk::that(Mood::Takes);
    let switched = SwitchedMeanwhile {
        splunk: &splunk,
        world: &world,
    };
    assert_eq!(world.run(&switched).await?, (1100, 0, false));
    let times = world.says().await?.1["turnedOff"].as_array().map(Vec::len);
    assert_eq!((times, *splunk.requests.lock()), (Some(3), 3));
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    Ok(())
}

/// A laptop that was offline sends what happened meanwhile. What happened more than a day before
/// is not sent on, and the destination says so.
#[tokio::test]
async fn what_arrived_more_than_a_day_after_it_happened_is_said() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [
        "SecurityEventItemV1",
        "SecurityEventLateArrivalV1",
        "SecurityEventLateArrivalV1_mv",
    ];
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let world = World::new(pool, ch).await?;
    let at = world.cursor + Duration::seconds(5);
    for (days, numbers) in [(0, 0..2), (3, 2..4), (400, 4..5)] {
        let before = Duration::days(days) + Duration::hours(1);
        world.arrive_late(before, at, numbers).await?;
    }
    let splunk = Splunk::that(Mood::Takes);
    assert_eq!(world.run(&splunk).await?, (2, 0, false));
    assert_eq!(*splunk.taken.lock(), [0, 1]);
    let (said, result) = world.says().await?;
    let from = at.format("%Y-%m-%d %H:%M UTC").to_string();
    assert!(
        said.starts_with(&format!("Not sent: 3 events that arrived from {from} to ")),
        "{said}"
    );
    assert!(
        said.ends_with(", more than a day after they happened."),
        "{said}"
    );
    assert_eq!(
        (&result["failure"], &result["notSent"]),
        (&json!(""), &json!(3))
    );

    // They are counted once, and only those that are for the destination.
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(world.says().await?.0, said);
    sqlx::query(r#"UPDATE "SecurityEventDestination" SET "sendScope" = 'detections'"#)
        .execute(&world.pool)
        .await?;
    let later = world.cursor + Duration::minutes(1);
    world.sent_up_to(later, Utc::now()).await?;
    world
        .arrive_late(Duration::days(2), later + Duration::seconds(5), 5..7)
        .await?;
    assert_eq!(world.run(&splunk).await?, (0, 0, false));
    assert_eq!(world.says().await?.1["notSent"], json!(3));
    Ok(())
}

/// A run that ends after any request leaves nothing that Splunk took to be sent again.
#[tokio::test]
async fn where_a_run_got_to_is_written_before_more_is_sent() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    world.arrive(0..1100).await?;
    let splunk = Splunk {
        watched: Some((world.pool.clone(), Mutex::default())),
        ..Splunk::that(Mood::Takes)
    };
    assert_eq!(world.run(&splunk).await?, (1100, 0, false));
    // A page holds 1,000 events and a request 500.
    let places = splunk
        .watched
        .as_ref()
        .map(|(_, places)| places.lock().clone());
    let last_of_the_first_page = "00000999-0000-7000-8000-000000000000";
    assert_eq!(places.unwrap_or_default(), ["", "", last_of_the_first_page]);
    Ok(())
}

/// An event refused by the SIEM whose message contains a null byte still writes `lastSendResult`
/// and moves the cursor so the other events are not sent again on the next run.
#[tokio::test]
async fn a_refused_event_with_null_byte_advances_cursor_and_does_not_resend_others() -> TestResult {
    #[derive(Debug)]
    struct RefusesNullByte {
        taken: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl DestinationTransport for RefusesNullByte {
        async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
            let messages: Vec<String> = request
                .body
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter_map(|line| line["event"]["message"].as_str().map(str::to_string))
                .collect();
            if messages.iter().any(|msg| msg.contains('\0')) {
                return Ok(DestinationAnswer {
                    status: 400,
                    body: json!({ "text": "Invalid\0format", "code": 6 }).to_string(),
                });
            }
            self.taken.lock().extend(messages);
            Ok(DestinationAnswer {
                status: 200,
                body: json!({ "text": "Success", "code": 0 }).to_string(),
            })
        }
    }

    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let world = World::new(pool, ch).await?;
    let at = world.cursor + Duration::seconds(5);
    let mut rows = String::new();
    for number in 0..5_i64 {
        let ts = at + Duration::milliseconds(250 * number);
        let message = if number == 2 {
            "2\0bad-user".to_string()
        } else {
            number.to_string()
        };
        let row = json!({
            "_id": format!("{number:08}-0000-7000-8000-000000000000"),
            "projectId": world.project,
            "time": format_clickhouse_datetime64(ts),
            "createdAt": format_clickhouse_datetime(ts),
            "retentionDate": format_clickhouse_datetime(ts + Duration::days(30)),
            "eventUid": number.to_string(),
            "categoryUid": 3,
            "classUid": 3002,
            "className": "Authentication",
            "message": message,
            "productName": "SSH",
        });
        rows.push_str(&format!("{row}\n"));
    }
    world
        .ch
        .insert_json_each_row_bytes("SecurityEventItemV1", rows.as_bytes())
        .await?;

    let transport = RefusesNullByte {
        taken: Mutex::default(),
    };
    let (sent, refused, failed) = world.run(&transport).await?;
    assert_eq!((sent, refused, failed), (4, 1, false));
    assert_eq!(*transport.taken.lock(), ["0", "1", "3", "4"]);

    let (said, result) = world.says().await?;
    assert!(said.contains("2\u{FFFD}bad-user"), "{said}");
    assert!(!said.contains('\0'), "{said}");
    assert_eq!(result["notSent"], json!(1));
    assert_eq!(result["waiting"][0]["name"], json!("2\u{FFFD}bad-user"));

    // Next run: cursor moved, so the 4 accepted events are not re-sent.
    let (sent_again, refused_again, _) = world.run(&transport).await?;
    assert_eq!((sent_again, refused_again), (0, 0));
    assert_eq!(*transport.taken.lock(), ["0", "1", "3", "4"]);
    Ok(())
}
